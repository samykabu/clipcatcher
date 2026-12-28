//! A copy of a vault key that Windows Hello opens, for one Windows account on one computer.
//!
//! How it is made: Windows Hello keeps one RSA key per vault (`ClipperFeed-v1-<vault id>`). The key
//! signs a fixed text after the person's PIN, face or fingerprint; the SHA-256 of that signature is
//! the extra secret ("entropy") with which DPAPI seals the vault key for this Windows account. To
//! open the copy both are needed: the account's DPAPI key and a fresh signature.
//!
//! What this rests on, and what it does not give:
//! - The signature must be the same every time. An RSA key credential signs with PKCS#1 v1.5, which
//!   is; Microsoft documents the key as RSA 2048 but not the padding. So nothing is stored before a
//!   second signature has opened the copy again ([`enrol`]). Should Windows ever sign differently,
//!   the copy stops opening and the passphrase is the way in.
//! - The copy is an extra way in, never the only one: every failure here is an error the caller
//!   answers with "use your passphrase". Nothing in this module changes the vault or its keys.
//! - Any program that runs as this Windows user may ask the same credential for the same signature.
//!   Windows shows its prompt, and a person who approves it has given that program what it needs.
//! - Without a TPM Windows keeps the Hello key in software, behind the PIN only.
//!
//! All Windows calls go through [`Windows`], so every flow is tested with [`Fake`] and no test asks
//! a real prompt.
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

/// The signed text. It is not a secret; the signature is.
const CHALLENGE: &[u8] = b"clipperfeed/hello/trial/v1";
const MAX_BLOB: usize = 16384;

/// A window handle (`HWND`) the Windows prompt belongs to.
pub type Window = isize;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// No PIN, face or fingerprint is set up for this Windows account, or this is not Windows.
    #[error("Windows Hello is not set up for this Windows account")]
    Unavailable,
    /// The person closed the prompt or chose another way.
    #[error("the Windows Hello prompt was cancelled")]
    Cancelled,
    /// Windows Hello has no key for this vault: never made, deleted, or gone with a PIN reset.
    #[error("Windows Hello has no key for this vault")]
    Missing,
    /// Windows answered with an error, for example a locked security device.
    #[error("Windows Hello refused: {0}")]
    Refused(String),
    /// Two signatures of the same text differed, so a copy could never be opened again.
    #[error("Windows Hello gave two different answers")]
    Unstable,
    /// The copy does not open here: another computer or account, a reset password, or damage.
    #[error("the Windows Hello copy does not open for this Windows account on this computer")]
    Unreadable,
    /// The copy opens but holds another key than the vault has now.
    #[error("the Windows Hello copy holds another key than this vault's")]
    WrongKey,
}

/// Everything this module asks of Windows.
pub trait Windows: Send + Sync {
    /// Whether this account can use Windows Hello now. Never prompts.
    fn supported(&self) -> Result<bool, Error>;
    /// Whether the named key exists. Never prompts.
    fn exists(&self, credential: &str) -> Result<bool, Error>;
    /// Makes the named key. Prompts.
    fn create(&self, credential: &str, window: Option<Window>) -> Result<(), Error>;
    /// Signs `challenge` with the named key. Prompts.
    fn sign(&self, credential: &str, challenge: &[u8], window: Option<Window>) -> Result<Zeroizing<Vec<u8>>, Error>;
    /// Removes the named key. Never prompts. A key that is not there is no error.
    fn delete(&self, credential: &str) -> Result<(), Error>;
    /// Seals for this Windows account. Never prompts.
    fn protect(&self, secret: &[u8], entropy: &[u8; 32]) -> Result<Vec<u8>, Error>;
    /// Opens what `protect` sealed for this account with the same entropy. Never prompts.
    fn unprotect(&self, blob: &[u8], entropy: &[u8; 32]) -> Result<Zeroizing<Vec<u8>>, Error>;
}

fn credential(id: uuid::Uuid) -> String {
    format!("ClipperFeed-v1-{id}")
}

/// Whether Windows Hello can be offered now. Never prompts; an error counts as no.
pub fn available(windows: &dyn Windows) -> bool {
    windows.supported().unwrap_or(false)
}

fn entropy(windows: &dyn Windows, name: &str, window: Option<Window>) -> Result<Zeroizing<[u8; 32]>, Error> {
    let signature = windows.sign(name, CHALLENGE, window)?;
    if signature.is_empty() {
        return Err(Error::Refused("empty signature".into()));
    }
    Ok(Zeroizing::new(Sha256::digest(&signature[..]).into()))
}

fn open(windows: &dyn Windows, info: &super::VaultInfo, blob: &[u8], entropy: &[u8; 32]) -> Result<super::Vault, Error> {
    let bytes = windows.unprotect(blob, entropy)?;
    let identity: super::pq::Identity = std::str::from_utf8(&bytes)
        .ok()
        .and_then(|text| text.parse().ok())
        .ok_or(Error::Unreadable)?;
    if identity.to_public().to_string() != info.public_key() {
        return Err(Error::WrongKey);
    }
    Ok(super::Vault::new(info.clone(), identity))
}

/// A copy that a second signature has opened again.
pub struct Enrolled {
    /// What to store. Useless without this Windows account and its Hello key.
    pub blob: Vec<u8>,
    /// The vault key as the copy gave it back.
    pub opened: super::Vault,
}

/// Makes the Windows Hello copy of `key` and proves it opens: sealed with one signature, opened with
/// a second one, compared with the key. The person answers a prompt for each signature, and one more
/// when the vault has no Hello key yet. On any error nothing is to be stored, and a Hello key made
/// by this call is removed again.
pub fn enrol(windows: &dyn Windows, key: &super::Vault, window: Option<Window>) -> Result<Enrolled, Error> {
    if !windows.supported()? {
        return Err(Error::Unavailable);
    }
    let name = credential(key.info.id());
    let made = !windows.exists(&name)?;
    if made {
        windows.create(&name, window)?;
    }
    let result = (|| {
        let first = entropy(windows, &name, window)?;
        let blob = windows.protect(key.secret.as_bytes(), &first)?;
        if blob.is_empty() || blob.len() > MAX_BLOB {
            return Err(Error::Unreadable);
        }
        let second = entropy(windows, &name, window)?;
        if *first != *second {
            return Err(Error::Unstable);
        }
        drop(first);
        let opened = open(windows, &key.info, &blob, &second)?;
        if *opened.secret != *key.secret {
            return Err(Error::WrongKey);
        }
        Ok(Enrolled { blob, opened })
    })();
    if result.is_err() && made {
        let _ = windows.delete(&name);
    }
    result
}

/// Opens a stored copy. Prompts once. Every error means: use the passphrase.
pub fn unlock(windows: &dyn Windows, info: &super::VaultInfo, blob: &[u8], window: Option<Window>) -> Result<super::Vault, Error> {
    if blob.is_empty() || blob.len() > MAX_BLOB {
        return Err(Error::Unreadable);
    }
    if !windows.supported()? {
        return Err(Error::Unavailable);
    }
    let entropy = entropy(windows, &credential(info.id()), window)?;
    open(windows, info, blob, &entropy)
}

/// Removes the vault's Hello key, so that no copy made with it opens any more. Never prompts.
pub fn forget(windows: &dyn Windows, id: uuid::Uuid) -> Result<(), Error> {
    windows.delete(&credential(id))
}

#[cfg(windows)]
pub use system::{prompts_for_window, System};

#[cfg(windows)]
mod system {
    use super::{Error, Window};
    use std::ffi::c_void;
    use windows::{
        core::{Array, Interface, GUID, HRESULT, HSTRING, PCWSTR},
        Security::{
            Credentials::{
                KeyCredential, KeyCredentialCreationOption, KeyCredentialManager as Manager,
                KeyCredentialOperationResult, KeyCredentialRetrievalResult, KeyCredentialStatus,
            },
            Cryptography::CryptographicBuffer as Buffer,
        },
        Win32::{
            Foundation::{LocalFree, HLOCAL},
            Security::Cryptography::*,
            System::WinRT::RoGetActivationFactory,
            UI::WindowsAndMessaging::{FindWindowW, GetForegroundWindow, SetForegroundWindow},
        },
    };
    use windows_future::IAsyncOperation;
    use zeroize::{Zeroize, Zeroizing};

    /// Windows itself.
    pub struct System;

    fn refused(error: windows::core::Error) -> Error {
        Error::Refused(format!("{:#010x}", error.code().0))
    }
    fn status(status: KeyCredentialStatus) -> Result<(), Error> {
        match status {
            KeyCredentialStatus::Success => Ok(()),
            KeyCredentialStatus::NotFound => Err(Error::Missing),
            KeyCredentialStatus::UserCanceled | KeyCredentialStatus::UserPrefersPassword => Err(Error::Cancelled),
            KeyCredentialStatus::SecurityDeviceLocked => Err(Error::Refused("security device locked".into())),
            KeyCredentialStatus::CredentialAlreadyExists => Err(Error::Refused("the key exists already".into())),
            other => Err(Error::Refused(format!("status {}", other.0))),
        }
    }

    // Windows 11 24H2 (UniversalApiContract 19) can tie the prompt to a window, which puts it in
    // front of that window. windows 0.62 has no bindings for the two interfaces; both hold one
    // method after IInspectable's six (windows.security.credentials.idl, SDK 10.0.26100):
    //   IKeyCredentialWithWindow::RequestSignForWindowAsync(WindowId, IBuffer*, IAsyncOperation**)
    //   IKeyCredentialManagerCreateWithWindowStatics::RequestCreateForWindowAsync(WindowId, HSTRING,
    //       KeyCredentialCreationOption, IAsyncOperation**)
    // A WindowId is one UINT64 holding the HWND.
    const SIGN_FOR_WINDOW: GUID = GUID::from_u128(0x050deb3b_b19c_4635_9df6_5650d66c62b1);
    const CREATE_FOR_WINDOW: GUID = GUID::from_u128(0x30b1b9c9_61ef_43e8_88ac_cc433b38d1a6);
    const FIRST_OWN_METHOD: usize = 6;

    /// The other interface of `object`, when this Windows has it.
    fn other(object: &impl Interface, iid: &GUID) -> Option<windows::core::IUnknown> {
        let mut raw = std::ptr::null_mut();
        // SAFETY: QueryInterface on a live object; a non-null answer is an owned reference.
        unsafe {
            if object.query(iid, &mut raw).is_ok() && !raw.is_null() {
                Some(windows::core::IUnknown::from_raw(raw))
            } else {
                None
            }
        }
    }
    /// The first method an interface adds to IInspectable.
    ///
    /// SAFETY: `interface` must be a live COM interface pointer of an IInspectable-derived interface
    /// whose first own method has the signature `F`.
    unsafe fn method<F: Copy>(interface: &windows::core::IUnknown) -> F {
        let table = *(interface.as_raw() as *const *const *const c_void);
        std::mem::transmute_copy(&*table.add(FIRST_OWN_METHOD))
    }
    fn sign_for_window(key: &KeyCredential, window: Window, data: &windows::Storage::Streams::IBuffer) -> Option<IAsyncOperation<KeyCredentialOperationResult>> {
        type Sign = unsafe extern "system" fn(*mut c_void, u64, *mut c_void, *mut *mut c_void) -> HRESULT;
        let with_window = other(key, &SIGN_FOR_WINDOW)?;
        let mut operation = std::ptr::null_mut();
        // SAFETY: the interface and method are the ones named above; `operation` receives an owned
        // IAsyncOperation<KeyCredentialOperationResult> on success.
        unsafe {
            let sign: Sign = method(&with_window);
            if sign(with_window.as_raw(), window as usize as u64, data.as_raw(), &mut operation).is_ok() && !operation.is_null() {
                Some(IAsyncOperation::from_raw(operation))
            } else {
                None
            }
        }
    }
    fn create_for_window(name: &HSTRING, window: Window) -> Option<IAsyncOperation<KeyCredentialRetrievalResult>> {
        type Create = unsafe extern "system" fn(*mut c_void, u64, *mut c_void, i32, *mut *mut c_void) -> HRESULT;
        // SAFETY: an activation factory is asked for by its class name.
        let factory: windows::core::IInspectable =
            unsafe { RoGetActivationFactory(&HSTRING::from("Windows.Security.Credentials.KeyCredentialManager")) }.ok()?;
        let statics = other(&factory, &CREATE_FOR_WINDOW)?;
        let mut operation = std::ptr::null_mut();
        // SAFETY: as in `sign_for_window`; an HSTRING is passed as its handle.
        unsafe {
            let create: Create = method(&statics);
            let name: *mut c_void = std::mem::transmute_copy(name);
            if create(statics.as_raw(), window as usize as u64, name, KeyCredentialCreationOption::FailIfExists.0, &mut operation).is_ok() && !operation.is_null() {
                Some(IAsyncOperation::from_raw(operation))
            } else {
                None
            }
        }
    }
    /// Whether this Windows can tie the two prompts to a window. Never prompts.
    pub fn prompts_for_window() -> (bool, bool) {
        // SAFETY: an activation factory is asked for by its class name.
        let create = unsafe { RoGetActivationFactory::<windows::core::IInspectable>(&HSTRING::from("Windows.Security.Credentials.KeyCredentialManager")) }
            .ok()
            .is_some_and(|factory| other(&factory, &CREATE_FOR_WINDOW).is_some());
        // The signing interface is on a key, and asking needs one. It came with the same contract.
        (create, create)
    }

    /// Older Windows opens the prompt behind the app's window. While `waiting`, bring it forward:
    /// the app is the foreground program then, so Windows lets it choose the foreground window.
    fn raise_prompt(waiting: std::sync::Arc<std::sync::atomic::AtomicBool>) {
        std::thread::spawn(move || {
            for _ in 0..50 {
                std::thread::sleep(std::time::Duration::from_millis(100));
                if !waiting.load(std::sync::atomic::Ordering::Acquire) {
                    return;
                }
                // SAFETY: plain window lookups; a stale handle makes SetForegroundWindow fail.
                unsafe {
                    if let Ok(prompt) = FindWindowW(windows::core::w!("Credential Dialog Xaml Host"), PCWSTR::null()) {
                        if !prompt.is_invalid() {
                            if GetForegroundWindow() != prompt {
                                let _ = SetForegroundWindow(prompt);
                            }
                            return;
                        }
                    }
                }
            }
        });
    }
    /// Runs a prompting operation; `tied` says the prompt already belongs to the app's window.
    fn prompt<T: windows::core::RuntimeType + 'static>(operation: IAsyncOperation<T>, tied: bool) -> Result<T, Error> {
        let waiting = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        if !tied {
            raise_prompt(waiting.clone());
        }
        let result = operation.join();
        waiting.store(false, std::sync::atomic::Ordering::Release);
        result.map_err(refused)
    }
    fn opened(name: &str) -> Result<KeyCredential, Error> {
        let found = Manager::OpenAsync(&HSTRING::from(name)).map_err(refused)?.join().map_err(refused)?;
        status(found.Status().map_err(refused)?)?;
        found.Credential().map_err(refused)
    }

    fn dpapi(input: &[u8], entropy: &[u8; 32], protect: bool) -> Result<Zeroizing<Vec<u8>>, Error> {
        // DPAPI only reads both buffers.
        let blob = |bytes: &[u8]| CRYPT_INTEGER_BLOB { cbData: bytes.len() as u32, pbData: bytes.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB::default();
        let data = blob(input);
        let salt = blob(entropy);
        let salt = Some(&salt as *const _);
        // SAFETY: DPAPI borrows the two buffers and returns a LocalAlloc buffer.
        unsafe {
            if protect {
                CryptProtectData(&data, PCWSTR::null(), salt, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
            } else {
                CryptUnprotectData(&data, None, salt, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
            }
            .map_err(|_| Error::Unreadable)?;
            if out.pbData.is_null() {
                return Err(Error::Unreadable);
            }
            let bytes = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
            let result = Zeroizing::new(bytes.to_vec());
            bytes.zeroize();
            let _ = LocalFree(Some(HLOCAL(out.pbData.cast())));
            Ok(result)
        }
    }

    impl super::Windows for System {
        fn supported(&self) -> Result<bool, Error> {
            Manager::IsSupportedAsync().map_err(refused)?.join().map_err(refused)
        }
        fn exists(&self, credential: &str) -> Result<bool, Error> {
            match opened(credential) {
                Ok(_) => Ok(true),
                Err(Error::Missing) => Ok(false),
                Err(error) => Err(error),
            }
        }
        fn create(&self, credential: &str, window: Option<Window>) -> Result<(), Error> {
            let name = HSTRING::from(credential);
            let plain = || prompt(Manager::RequestCreateAsync(&name, KeyCredentialCreationOption::FailIfExists).map_err(refused)?, false);
            // A prompt that could not be tied to the window is asked the older way. A cancelled one
            // is an answer, not an error, so nobody is asked twice.
            let created = match window.and_then(|window| create_for_window(&name, window)).map(|operation| prompt(operation, true)) {
                Some(Ok(created)) => created,
                Some(Err(_)) | None => plain()?,
            };
            status(created.Status().map_err(refused)?)
        }
        fn sign(&self, credential: &str, challenge: &[u8], window: Option<Window>) -> Result<Zeroizing<Vec<u8>>, Error> {
            let key = opened(credential)?;
            let data = Buffer::CreateFromByteArray(challenge).map_err(refused)?;
            let plain = || prompt(key.RequestSignAsync(&data).map_err(refused)?, false);
            let signed = match window.and_then(|window| sign_for_window(&key, window, &data)).map(|operation| prompt(operation, true)) {
                Some(Ok(signed)) => signed,
                Some(Err(_)) | None => plain()?,
            };
            status(signed.Status().map_err(refused)?)?;
            let mut bytes = Array::<u8>::new();
            Buffer::CopyToByteArray(&signed.Result().map_err(refused)?, &mut bytes).map_err(refused)?;
            let signature = Zeroizing::new(bytes.to_vec());
            bytes[..].zeroize();
            Ok(signature)
        }
        fn delete(&self, credential: &str) -> Result<(), Error> {
            if !self.exists(credential)? {
                return Ok(());
            }
            Manager::DeleteAsync(&HSTRING::from(credential)).map_err(refused)?.join().map_err(refused)
        }
        fn protect(&self, secret: &[u8], entropy: &[u8; 32]) -> Result<Vec<u8>, Error> {
            Ok(dpapi(secret, entropy, true)?.to_vec())
        }
        fn unprotect(&self, blob: &[u8], entropy: &[u8; 32]) -> Result<Zeroizing<Vec<u8>>, Error> {
            dpapi(blob, entropy, false)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::super::Windows;
        use super::*;

        // DPAPI asks nothing and makes no Hello key, so it is safe to run for real.
        #[test]
        fn dpapi_opens_only_with_the_same_entropy() {
            let sealed = System.protect(b"a vault key", &[7; 32]).unwrap();
            assert!(!sealed.windows(11).any(|part| part == b"a vault key"));
            assert_eq!(&System.unprotect(&sealed, &[7; 32]).unwrap()[..], b"a vault key");
            assert_eq!(System.unprotect(&sealed, &[8; 32]).unwrap_err(), Error::Unreadable);
            let mut damaged = sealed.clone();
            let last = damaged.len() - 1;
            damaged[last] ^= 1;
            assert_eq!(System.unprotect(&damaged, &[7; 32]).unwrap_err(), Error::Unreadable);
            assert_eq!(System.unprotect(b"", &[7; 32]).unwrap_err(), Error::Unreadable);
        }
        #[test]
        fn statuses_become_plain_errors() {
            assert_eq!(status(KeyCredentialStatus::Success), Ok(()));
            assert_eq!(status(KeyCredentialStatus::NotFound), Err(Error::Missing));
            assert_eq!(status(KeyCredentialStatus::UserCanceled), Err(Error::Cancelled));
            assert_eq!(status(KeyCredentialStatus::UserPrefersPassword), Err(Error::Cancelled));
            assert!(matches!(status(KeyCredentialStatus::SecurityDeviceLocked), Err(Error::Refused(_))));
            assert!(matches!(status(KeyCredentialStatus::UnknownError), Err(Error::Refused(_))));
        }
    }
}

#[cfg(any(test, feature = "hello-fake"))]
pub use fake::{Answer, Fake};

/// A Windows that tests script: which prompts are approved, what happens to the Hello keys and to
/// the account. It never touches the real Windows Hello or DPAPI.
#[cfg(any(test, feature = "hello-fake"))]
mod fake {
    use super::{Error, Window, Windows};
    use sha2::{Digest, Sha256};
    use std::collections::{HashMap, VecDeque};
    use std::sync::Mutex;
    use zeroize::Zeroizing;

    /// What the person, or Windows, does with one prompt.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum Answer {
        Approve,
        Cancel,
        /// Windows fails, for example the security device is locked.
        Refuse,
    }
    /// One prompt Windows showed: what for, which key, in front of which window.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Prompt {
        pub create: bool,
        pub credential: String,
        pub window: Option<Window>,
    }
    #[derive(Default)]
    struct State {
        supported: bool,
        fails: bool,
        unstable: bool,
        account: u64,
        keys: HashMap<String, u64>,
        made: u64,
        signed: u64,
        answers: VecDeque<Answer>,
        prompts: Vec<Prompt>,
        asked: usize,
    }
    pub struct Fake(Mutex<State>);

    impl Default for Fake {
        fn default() -> Self {
            Self::new()
        }
    }
    impl Fake {
        /// A computer where Windows Hello is set up and every prompt is approved.
        pub fn new() -> Self {
            Self(Mutex::new(State { supported: true, ..State::default() }))
        }
        fn state(&self) -> std::sync::MutexGuard<'_, State> {
            self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
        }
        /// The person sets up, or removes, the PIN.
        pub fn set_up(&self, on: bool) {
            self.state().supported = on;
        }
        /// Windows cannot even say whether Hello is set up.
        pub fn fail_the_question(&self, on: bool) {
            self.state().fails = on;
        }
        /// The answers to the next prompts, in order. Prompts beyond them are approved.
        pub fn answer(&self, answers: impl IntoIterator<Item = Answer>) {
            self.state().answers.extend(answers);
        }
        /// Every signature differs from the one before.
        pub fn sign_differently_each_time(&self, on: bool) {
            self.state().unstable = on;
        }
        /// A PIN reset: Windows makes a new container and every Hello key is gone.
        pub fn reset_pin(&self) {
            self.state().keys.clear();
        }
        /// Another computer or Windows account, or a reset Windows password: DPAPI has another key.
        pub fn other_account(&self) {
            self.state().account += 1;
        }
        pub fn has_key(&self, credential: &str) -> bool {
            self.state().keys.contains_key(credential)
        }
        pub fn keys(&self) -> usize {
            self.state().keys.len()
        }
        /// Every prompt shown so far.
        pub fn prompts(&self) -> Vec<Prompt> {
            self.state().prompts.clone()
        }
        /// How often Windows was asked whether Hello is set up.
        pub fn asked(&self) -> usize {
            self.state().asked
        }
        fn prompt(state: &mut State, create: bool, credential: &str, window: Option<Window>) -> Result<(), Error> {
            state.prompts.push(Prompt { create, credential: credential.into(), window });
            match state.answers.pop_front().unwrap_or(Answer::Approve) {
                Answer::Approve => Ok(()),
                Answer::Cancel => Err(Error::Cancelled),
                Answer::Refuse => Err(Error::Refused("security device locked".into())),
            }
        }
        fn pad(account: u64, entropy: &[u8; 32], length: usize) -> Vec<u8> {
            let mut pad = Vec::new();
            let mut block = 0u64;
            while pad.len() < length {
                pad.extend(Sha256::new().chain_update(b"pad").chain_update(account.to_le_bytes()).chain_update(entropy).chain_update(block.to_le_bytes()).finalize());
                block += 1;
            }
            pad.truncate(length);
            pad
        }
        fn tag(account: u64, entropy: &[u8; 32], sealed: &[u8]) -> [u8; 32] {
            Sha256::new().chain_update(b"tag").chain_update(account.to_le_bytes()).chain_update(entropy).chain_update(sealed).finalize().into()
        }
    }
    impl Windows for Fake {
        fn supported(&self) -> Result<bool, Error> {
            let mut state = self.state();
            state.asked += 1;
            if state.fails {
                return Err(Error::Refused("no answer".into()));
            }
            Ok(state.supported)
        }
        fn exists(&self, credential: &str) -> Result<bool, Error> {
            Ok(self.state().keys.contains_key(credential))
        }
        fn create(&self, credential: &str, window: Option<Window>) -> Result<(), Error> {
            let mut state = self.state();
            if !state.supported {
                return Err(Error::Unavailable);
            }
            if state.keys.contains_key(credential) {
                return Err(Error::Refused("the key exists already".into()));
            }
            Self::prompt(&mut state, true, credential, window)?;
            state.made += 1;
            let key = state.made;
            state.keys.insert(credential.into(), key);
            Ok(())
        }
        fn sign(&self, credential: &str, challenge: &[u8], window: Option<Window>) -> Result<Zeroizing<Vec<u8>>, Error> {
            let mut state = self.state();
            if !state.supported {
                return Err(Error::Unavailable);
            }
            let key = *state.keys.get(credential).ok_or(Error::Missing)?;
            Self::prompt(&mut state, false, credential, window)?;
            state.signed += 1;
            let turn = if state.unstable { state.signed } else { 0 };
            Ok(Zeroizing::new(
                Sha256::new().chain_update(b"signature").chain_update(key.to_le_bytes()).chain_update(turn.to_le_bytes()).chain_update(challenge).finalize().to_vec(),
            ))
        }
        fn delete(&self, credential: &str) -> Result<(), Error> {
            self.state().keys.remove(credential);
            Ok(())
        }
        fn protect(&self, secret: &[u8], entropy: &[u8; 32]) -> Result<Vec<u8>, Error> {
            let account = self.state().account;
            let mut sealed: Vec<u8> = secret.iter().zip(Self::pad(account, entropy, secret.len())).map(|(byte, pad)| byte ^ pad).collect();
            let tag = Self::tag(account, entropy, &sealed);
            sealed.extend(tag);
            Ok(sealed)
        }
        fn unprotect(&self, blob: &[u8], entropy: &[u8; 32]) -> Result<Zeroizing<Vec<u8>>, Error> {
            let account = self.state().account;
            let length = blob.len().checked_sub(32).ok_or(Error::Unreadable)?;
            let (sealed, tag) = blob.split_at(length);
            if Self::tag(account, entropy, sealed) != tag {
                return Err(Error::Unreadable);
            }
            Ok(Zeroizing::new(sealed.iter().zip(Self::pad(account, entropy, length)).map(|(byte, pad)| byte ^ pad).collect()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Opened, Vault};

    const WINDOW: Option<Window> = Some(0x51);
    fn vault() -> Vault {
        Vault::generate(uuid::Uuid::new_v4()).unwrap()
    }
    fn name(key: &Vault) -> String {
        credential(key.info().id())
    }
    /// The key `opened` reads what `key` sealed, and the other way round.
    fn same(key: &Vault, opened: &Vault) -> bool {
        let reads = |writer: &Vault, reader: &Vault| matches!(reader.open(&writer.seal(b"sample").unwrap()), Ok(Opened::Verified(text)) if &text[..] == b"sample");
        reads(key, opened) && reads(opened, key)
    }
    fn failed(result: Result<Enrolled, Error>) -> Error {
        result.err().expect("the copy must not be made")
    }
    fn refused(result: Result<Vault, Error>) -> Error {
        result.err().expect("the copy must not open")
    }

    #[test]
    fn a_copy_is_made_with_two_signatures_and_opens_the_vault() {
        let (windows, key) = (Fake::new(), vault());
        let enrolled = enrol(&windows, &key, WINDOW).unwrap();
        assert!(same(&key, &enrolled.opened));
        // One prompt makes the Hello key, one seals, one proves that the copy opens again.
        let prompts = windows.prompts();
        assert_eq!(prompts.iter().map(|prompt| prompt.create).collect::<Vec<_>>(), [true, false, false]);
        assert!(prompts.iter().all(|prompt| prompt.window == WINDOW && prompt.credential == name(&key)));
        // The vault key is nowhere in what is stored.
        let secret = key.secret.as_bytes();
        assert!(!enrolled.blob.windows(secret.len()).any(|part| part == secret));
        let opened = unlock(&windows, key.info(), &enrolled.blob, WINDOW).unwrap();
        assert!(same(&key, &opened));
        assert_eq!(windows.prompts().len(), 4);
    }
    #[test]
    fn the_name_and_the_signed_text_stay_as_they_were() {
        let id = uuid::Uuid::parse_str("6f1e7f0a-5f5c-4b0e-9d58-2f7f3f0f6b11").unwrap();
        assert_eq!(credential(id), "ClipperFeed-v1-6f1e7f0a-5f5c-4b0e-9d58-2f7f3f0f6b11");
        assert_eq!(CHALLENGE, b"clipperfeed/hello/trial/v1");
    }
    #[test]
    fn asking_whether_hello_is_set_up_never_prompts_and_follows_the_pin() {
        let windows = Fake::new();
        windows.set_up(false);
        assert!(!available(&windows));
        // The person sets up a PIN later.
        windows.set_up(true);
        assert!(available(&windows));
        windows.fail_the_question(true);
        assert!(!available(&windows));
        assert!(windows.prompts().is_empty());
        assert_eq!(windows.keys(), 0);
    }
    #[test]
    fn without_hello_nothing_is_asked_or_made() {
        let (windows, key) = (Fake::new(), vault());
        let enrolled = enrol(&windows, &key, WINDOW).unwrap();
        windows.set_up(false);
        assert_eq!(failed(enrol(&windows, &vault(), WINDOW)), Error::Unavailable);
        assert_eq!(refused(unlock(&windows, key.info(), &enrolled.blob, WINDOW)), Error::Unavailable);
        assert_eq!(windows.prompts().len(), 3);
        assert_eq!(windows.keys(), 1);
    }
    #[test]
    fn a_cancelled_prompt_at_any_step_stores_nothing_and_leaves_no_key() {
        for step in 0..3 {
            let (windows, key) = (Fake::new(), vault());
            let mut answers = vec![Answer::Approve; step];
            answers.push(Answer::Cancel);
            windows.answer(answers);
            assert_eq!(failed(enrol(&windows, &key, WINDOW)), Error::Cancelled, "step {step}");
            assert_eq!(windows.prompts().len(), step + 1);
            assert!(!windows.has_key(&name(&key)), "step {step}");
            // The next try starts from nothing and works.
            assert!(same(&key, &enrol(&windows, &key, WINDOW).unwrap().opened));
        }
    }
    #[test]
    fn a_refusal_of_windows_stores_nothing() {
        let (windows, key) = (Fake::new(), vault());
        windows.answer([Answer::Approve, Answer::Refuse]);
        assert!(matches!(failed(enrol(&windows, &key, WINDOW)), Error::Refused(_)));
        assert!(!windows.has_key(&name(&key)));
    }
    #[test]
    fn signatures_that_differ_are_noticed_before_anything_is_stored() {
        let (windows, key) = (Fake::new(), vault());
        windows.sign_differently_each_time(true);
        assert_eq!(failed(enrol(&windows, &key, WINDOW)), Error::Unstable);
        assert!(!windows.has_key(&name(&key)));
    }
    #[test]
    fn a_copy_made_before_signatures_changed_no_longer_opens() {
        let (windows, key) = (Fake::new(), vault());
        let enrolled = enrol(&windows, &key, WINDOW).unwrap();
        windows.sign_differently_each_time(true);
        assert_eq!(refused(unlock(&windows, key.info(), &enrolled.blob, WINDOW)), Error::Unreadable);
    }
    #[test]
    fn a_failed_new_copy_keeps_the_hello_key_an_older_copy_needs() {
        let (windows, key) = (Fake::new(), vault());
        let enrolled = enrol(&windows, &key, WINDOW).unwrap();
        windows.answer([Answer::Cancel]);
        assert_eq!(failed(enrol(&windows, &key, WINDOW)), Error::Cancelled);
        assert!(windows.has_key(&name(&key)));
        assert!(same(&key, &unlock(&windows, key.info(), &enrolled.blob, WINDOW).unwrap()));
        // Turning it on again uses the same Hello key: two prompts, and both copies open.
        let before = windows.prompts().len();
        let again = enrol(&windows, &key, WINDOW).unwrap();
        assert_eq!(windows.prompts().len(), before + 2);
        assert!(same(&key, &unlock(&windows, key.info(), &again.blob, WINDOW).unwrap()));
        assert!(same(&key, &unlock(&windows, key.info(), &enrolled.blob, WINDOW).unwrap()));
    }
    #[test]
    fn a_cancelled_unlock_changes_nothing_and_the_next_one_works() {
        let (windows, key) = (Fake::new(), vault());
        let enrolled = enrol(&windows, &key, WINDOW).unwrap();
        windows.answer([Answer::Cancel, Answer::Refuse]);
        assert_eq!(refused(unlock(&windows, key.info(), &enrolled.blob, WINDOW)), Error::Cancelled);
        assert!(matches!(refused(unlock(&windows, key.info(), &enrolled.blob, WINDOW)), Error::Refused(_)));
        assert!(same(&key, &unlock(&windows, key.info(), &enrolled.blob, WINDOW).unwrap()));
    }
    #[test]
    fn after_a_pin_reset_or_a_deleted_key_the_copy_is_dead_and_can_be_made_again() {
        let (windows, key) = (Fake::new(), vault());
        let enrolled = enrol(&windows, &key, WINDOW).unwrap();
        windows.reset_pin();
        let before = windows.prompts().len();
        assert_eq!(refused(unlock(&windows, key.info(), &enrolled.blob, WINDOW)), Error::Missing);
        // Nothing was asked: the key is simply not there.
        assert_eq!(windows.prompts().len(), before);
        // The person unlocks with the passphrase and turns Hello on again: a new key, a new copy.
        let again = enrol(&windows, &key, WINDOW).unwrap();
        assert!(same(&key, &unlock(&windows, key.info(), &again.blob, WINDOW).unwrap()));
        // The old copy was sealed with the old key's signature.
        assert_eq!(refused(unlock(&windows, key.info(), &enrolled.blob, WINDOW)), Error::Unreadable);
        forget(&windows, key.info().id()).unwrap();
        assert_eq!(refused(unlock(&windows, key.info(), &again.blob, WINDOW)), Error::Missing);
        // Forgetting what is not there is no error.
        forget(&windows, key.info().id()).unwrap();
    }
    #[test]
    fn a_copy_taken_to_another_account_or_computer_does_not_open() {
        let (windows, key) = (Fake::new(), vault());
        let enrolled = enrol(&windows, &key, WINDOW).unwrap();
        // The same account elsewhere has no Hello key for the vault.
        let elsewhere = Fake::new();
        assert_eq!(refused(unlock(&elsewhere, key.info(), &enrolled.blob, WINDOW)), Error::Missing);
        // Even with a Hello key of the same name there, the signature and the account differ.
        enrol(&elsewhere, &key, WINDOW).unwrap();
        elsewhere.other_account();
        assert_eq!(refused(unlock(&elsewhere, key.info(), &enrolled.blob, WINDOW)), Error::Unreadable);
        // Here, after the Windows password was reset (DPAPI lost its key), it does not open either.
        windows.other_account();
        assert_eq!(refused(unlock(&windows, key.info(), &enrolled.blob, WINDOW)), Error::Unreadable);
    }
    #[test]
    fn a_copy_of_an_older_key_is_refused_after_the_vault_got_a_new_one() {
        let (windows, old) = (Fake::new(), vault());
        let enrolled = enrol(&windows, &old, WINDOW).unwrap();
        // Re-encrypting gives the same vault a new key.
        let new = Vault::generate(old.info().id()).unwrap();
        assert_eq!(refused(unlock(&windows, new.info(), &enrolled.blob, WINDOW)), Error::WrongKey);
        // A copy of the new key uses the same Hello key and opens only the new vault key.
        let again = enrol(&windows, &new, WINDOW).unwrap();
        assert!(same(&new, &unlock(&windows, new.info(), &again.blob, WINDOW).unwrap()));
        assert_eq!(refused(unlock(&windows, old.info(), &again.blob, WINDOW)), Error::WrongKey);
    }
    #[test]
    fn each_vault_has_its_own_hello_key() {
        let (windows, one, two) = (Fake::new(), vault(), vault());
        let first = enrol(&windows, &one, WINDOW).unwrap();
        let second = enrol(&windows, &two, WINDOW).unwrap();
        assert_eq!(windows.keys(), 2);
        assert_eq!(refused(unlock(&windows, two.info(), &first.blob, WINDOW)), Error::Unreadable);
        forget(&windows, one.info().id()).unwrap();
        assert!(same(&two, &unlock(&windows, two.info(), &second.blob, WINDOW).unwrap()));
    }
    #[test]
    fn damaged_empty_and_oversized_copies_are_refused_without_a_prompt() {
        let (windows, key) = (Fake::new(), vault());
        let enrolled = enrol(&windows, &key, WINDOW).unwrap();
        let before = windows.prompts().len();
        assert_eq!(refused(unlock(&windows, key.info(), b"", WINDOW)), Error::Unreadable);
        assert_eq!(refused(unlock(&windows, key.info(), &vec![0; MAX_BLOB + 1], WINDOW)), Error::Unreadable);
        assert_eq!(windows.prompts().len(), before);
        let mut damaged = enrolled.blob.clone();
        damaged[3] ^= 1;
        assert_eq!(refused(unlock(&windows, key.info(), &damaged, WINDOW)), Error::Unreadable);
        assert_eq!(refused(unlock(&windows, key.info(), &enrolled.blob[..40], WINDOW)), Error::Unreadable);
    }
    #[test]
    fn the_prompt_is_asked_without_a_window_when_there_is_none() {
        let (windows, key) = (Fake::new(), vault());
        let enrolled = enrol(&windows, &key, None).unwrap();
        assert!(windows.prompts().iter().all(|prompt| prompt.window.is_none()));
        assert!(same(&key, &unlock(&windows, key.info(), &enrolled.blob, WINDOW).unwrap()));
    }
}
