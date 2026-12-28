use proptest::prelude::*;
use std::{fs, path::PathBuf, process::Command};
use uuid::Uuid;
use vault_crypto::*;

const PHRASE: &str = "synthetic sample only never reuse";
const SAMPLE: &[u8] = "مرحبا\n# Synthetic sample\n".as_bytes();
fn vault() -> Vault {
    Vault::generate(Uuid::new_v4()).unwrap()
}

#[test]
#[ignore = "regenerate only in a fresh temporary fixture directory"]
fn generate() {
    let dir = PathBuf::from(std::env::var_os("CLIPPERFEED_PROFILE_DIR").unwrap()).join("v1");
    fs::create_dir_all(dir.parent().unwrap()).unwrap();
    fs::create_dir(&dir).unwrap();
    let v = vault();
    let (key, wrap) = v.wrap_recovery().unwrap();
    fs::write(dir.join("sample-key.txt"), format!("{}\n", key.as_str())).unwrap();
    fs::write(dir.join("vault.json"), v.info().json()).unwrap();
    fs::write(dir.join("recovery.age"), wrap).unwrap();
    fs::write(dir.join("clip.md.age"), v.seal(SAMPLE).unwrap()).unwrap();
    let start = std::time::Instant::now();
    fs::write(
        dir.join("passphrase.age"),
        v.wrap_passphrase(PHRASE).unwrap(),
    )
    .unwrap();
    eprintln!("wrap took {:?}", start.elapsed());
}

fn sample() -> Vault {
    let info = VaultInfo::parse(&fs::read("tests/v1/vault.json").unwrap()).unwrap();
    info.unlock_recovery(
        &fs::read_to_string("tests/v1/sample-key.txt").unwrap(),
        &fs::read("tests/v1/recovery.age").unwrap(),
    )
    .unwrap()
}
#[test]
fn fixed_recovery() {
    let v = sample();
    assert!(
        matches!(v.open(&fs::read("tests/v1/clip.md.age").unwrap()),Ok(Opened::Verified(x)) if *x==SAMPLE)
    );
    for tool in ["age", "rage"] {
        assert!(
            matches!(v.open(&fs::read(format!("tests/v1/{tool}.age")).unwrap()),Ok(Opened::Unknown(x)) if *x==SAMPLE)
        );
    }
}
#[test]
fn fixed_passphrase() {
    let v = sample();
    let wrap = fs::read("tests/v1/passphrase.age").unwrap();
    let start = std::time::Instant::now();
    let other = v.info().unlock_passphrase(PHRASE, &wrap).unwrap();
    eprintln!("unlock took {:?}", start.elapsed());
    assert!(other.database_key() == v.database_key());
    assert!(matches!(
        v.info().unlock_passphrase("wrong", &wrap),
        Err(Error::Unlock)
    ));
}

#[test]
#[ignore = "requires age and rage on PATH"]
fn interop() {
    let v = sample();
    let dir = PathBuf::from(std::env::var_os("CLIPPERFEED_PROFILE_DIR").unwrap())
        .join(Uuid::new_v4().to_string());
    fs::create_dir_all(&dir).unwrap();
    let id = dir.join("test-identity");
    let data = dir.join("test.md");
    for tool in ["age", "rage"] {
        assert!(Command::new(tool)
            .args(["-d", "-i", "tests/v1/sample-key.txt", "-o"])
            .arg(&id)
            .arg("tests/v1/recovery.age")
            .status()
            .unwrap()
            .success());
        assert!(Command::new(tool)
            .args(["-d", "-i"])
            .arg(&id)
            .arg("-o")
            .arg(&data)
            .arg("tests/v1/clip.md.age")
            .status()
            .unwrap()
            .success());
        fs::remove_file(&id).unwrap();
        assert!(fs::read(&data).unwrap() == SAMPLE);
        let output = dir.join(format!("{tool}.age"));
        assert!(Command::new(tool)
            .args(["-r", v.info().public_key(), "-o"])
            .arg(&output)
            .arg(&data)
            .status()
            .unwrap()
            .success());
        assert!(matches!(v.open(&fs::read(output).unwrap()),Ok(Opened::Unknown(x)) if *x==SAMPLE));
        fs::remove_file(&data).unwrap();
    }
    println!("Synthetic outputs in {}", dir.display());
}

#[test]
fn pins_rewrap_and_limits() {
    let a = vault();
    let b = vault();
    let (key, wrap) = a.wrap_recovery().unwrap();
    assert!(matches!(
        b.info().unlock_recovery(&key, &wrap),
        Err(Error::Unlock)
    ));
    assert!(a.info().check_pin(&a.info().json()).is_ok());
    assert_eq!(a.info().check_pin(&b.info().json()), Err(Error::Mismatch));
    let mut json: serde_json::Value = serde_json::from_slice(&a.info().json()).unwrap();
    json["publicKey"] = b.info().public_key().into();
    assert_eq!(
        a.info().check_pin(&serde_json::to_vec(&json).unwrap()),
        Err(Error::Mismatch)
    );
    json["version"] = 2.into();
    assert!(matches!(
        VaultInfo::parse(&serde_json::to_vec(&json).unwrap()),
        Err(Error::Version)
    ));
    assert!(matches!(
        VaultInfo::parse(&[0; MAX_METADATA + 1]),
        Err(Error::Limit)
    ));
    assert!(matches!(
        a.info().unlock_passphrase("x", &[0; MAX_WRAP + 1]),
        Err(Error::Limit)
    ));
    assert_eq!(a.wrap_passphrase("too short"), Err(Error::Weak));
    assert_eq!(encrypted_name("عمل.md").unwrap(), "عمل.md.age");
    assert!(encrypted_name("../work.md").is_err());
    assert!(encrypted_name("work.md.age").is_err());
    let file = a.seal(SAMPLE).unwrap();
    assert!(b.open(&file).is_err());
    assert!(matches!(
        a.open(&a.info().seal_inbox(SAMPLE).unwrap()),
        Ok(Opened::Unknown(_))
    ));
    let (next, second) = a.wrap_recovery().unwrap();
    assert!(a.info().unlock_recovery(&key, &second).is_err());
    assert!(
        a.info()
            .unlock_recovery(&next, &second)
            .unwrap()
            .database_key()
            == a.database_key()
    );
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 24, failure_persistence: None, ..ProptestConfig::default() })]
    #[test]
    fn round_trip_and_damage(data in prop::collection::vec(any::<u8>(),0..4096), index in any::<usize>()) {
        let v=vault();
        let mut file=v.seal(&data).unwrap();
        prop_assert!(matches!(v.open(&file),Ok(Opened::Verified(x)) if *x==data));
        let i=index%file.len();
        prop_assert!(v.open(&file[..i]).is_err());
        file[i]^=1;
        prop_assert!(v.open(&file).is_err());
    }
}

#[test]
fn rename_and_replay_require_local_history() {
    let v = vault();
    let first = v.seal(b"earlier").unwrap();
    let second = v.seal(b"later").unwrap();
    // Authenticated content has no path or revision binding. A caller must
    // compare decrypted IDs and revisions against its own index.
    for file in [&second, &first, &first] {
        assert!(matches!(v.open(file), Ok(Opened::Verified(_))));
    }
}

#[test]
fn stream_boundaries() {
    let v = vault();
    for len in [0, 65535, 65536, 65537, 131072] {
        let data = vec![42; len];
        let file = v.seal(&data).unwrap();
        assert!(matches!(v.open(&file), Ok(Opened::Verified(x)) if *x == data));
        assert!(v.open(&file[..file.len() - 1]).is_err());
    }
    assert!(matches!(v.open(&vec![0; MAX_FILE + 1]), Err(Error::Limit)));
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, failure_persistence: None, ..ProptestConfig::default() })]
    #[test]
    fn fuzz_parsers(bytes in prop::collection::vec(any::<u8>(),0..8193)) {
        let _ = VaultInfo::parse(&bytes);
        let v = sample();
        let _ = v.open(&bytes);
        let mut header = b"age-encryption.org/v1\n-> mlkem768x25519 ".to_vec();
        header.extend_from_slice(&bytes);
        header.extend_from_slice(b"\n--- ");
        let _ = v.open(&header);
    }
}
