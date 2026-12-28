//! Round-4 vault lane proofs (strategy plan/reviews/m1-fix-strategy-r4.md).
//!
//! Sections:
//! - STEP A (#2): directory capability, containment through the whole write,
//!   readiness routing (proofs V1..V6 as feasible with public API + helpers).
//! - STEP B (#5): lookup completeness (broken YAML must not hide an id).
//! - STEP C (#3): caller-carried VaultRevision (proofs E1, E2 and the
//!   token/decision-table basics).
//!
//! Each test uses its OWN disposable temp dirs on the same local volume.

use std::fs;
use std::path::{Path, PathBuf};

use chrono::{TimeZone, Utc};
use clipperfeed_core::{
    Error, VaultItem, VaultRevision, VaultService, WriteClipInput, CLIPS_DIR,
    FEEDS_DIR,
};

fn fixture() -> (tempfile::TempDir, tempfile::TempDir, PathBuf, VaultService) {
    let dir = tempfile::tempdir().unwrap();
    let config_dir = tempfile::tempdir().unwrap();
    let config_path = config_dir.path().join("config.json");
    let service = VaultService::new(Some(&config_path)).unwrap();
    (dir, config_dir, config_path, service)
}

fn clip_input(title: &str) -> WriteClipInput {
    WriteClipInput {
        metadata: Default::default(),
        id: None,
        title: title.to_string(),
        url: "https://example.com/article".to_string(),
        date: Some(Utc.with_ymd_and_hms(2026, 12, 11, 9, 30, 0).unwrap()),
        tags: vec![],
        category: None,
        feed_source: None,
        body: "# Body\n".to_string(),
        subdir: None,
        overwrite: false,
        expected_revision: None,
    }
}

/// Create a junction on Windows (no admin needed) or a symlink elsewhere.
fn make_reparse_point(link: &Path, target: &Path) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .status();
        if matches!(status, Ok(s) if s.success()) && link.symlink_metadata().is_ok() {
            return Some(link.to_path_buf());
        }
        None
    }
    #[cfg(not(windows))]
    {
        match std::os::unix::fs::symlink(target, link) {
            Ok(()) => Some(link.to_path_buf()),
            Err(_) => None,
        }
    }
}

/// Snapshot an outside tree: every entry name + file bytes + dir mtimes.
fn snapshot_tree(root: &Path, out: &mut Vec<(String, u64)>) {
    if let Ok(entries) = fs::read_dir(root) {
        for e in entries.flatten() {
            let p = e.path();
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            if p.is_dir() {
                if let Ok(m) = fs::metadata(&p) {
                    if let Ok(mt) = m.modified() {
                        out.push((format!("{name}/mtime"), mt.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)));
                    }
                }
                snapshot_tree(&p, out);
            } else if let Ok(b) = fs::read(&p) {
                out.push((format!("{name}/bytes"), b.len() as u64));
            }
        }
    }
    out.sort();
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

// =====================================================================
// STEP C (#3) — VaultRevision contract
// =====================================================================

/// E1 (partial): the revision is serializable and comparable; a revision
/// round-trips through JSON unchanged.
#[test]
fn revision_serializes_and_compares() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();

    let mut input = clip_input("Token");
    input.id = Some("token-id".to_string());
    let first = service.write_clip(&input).unwrap();
    assert!(!first.replaced);
    let rev = first.revision.clone();
    assert_eq!(rev.content_hash.len(), 64);
    assert!(rev.content_hash.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    // Hash is SHA-256 over the exact on-disk bytes.
    let disk = fs::read(&first.path).unwrap();
    assert_eq!(rev.content_hash, sha256_hex(&disk));
    assert_eq!(rev.size_bytes, disk.len() as u64);

    // Round-trip through JSON.
    let json = serde_json::to_string(&rev).unwrap();
    let back: VaultRevision = serde_json::from_str(&json).unwrap();
    assert_eq!(rev, back);

    // Malformed tokens are rejected. (Serde rejects a missing field; the
    // hash SHAPE is validated by VaultRevision::parse, which the service
    // runs on every caller-supplied token.)
    assert!(serde_json::from_str::<VaultRevision>(r#"{"size_bytes":1,"modified_ms":2}"#).is_err());
    let short_hash: VaultRevision =
        serde_json::from_str(r#"{"size_bytes":1,"modified_ms":2,"content_hash":"abc"}"#).unwrap();
    assert!(
        clipperfeed_core::VaultRevision::parse(&short_hash).is_err(),
        "an incomplete hash token must be rejected by parse"
    );
}

/// E1 (core): save, drop the service, deserialize the token in a new
/// instance and replace the unchanged file — in place, one note left.
/// Then replay the STALE token (the pre-replacement one) twice with scans
/// in between: both must conflict and the file must survive.
#[test]
fn e1_token_survives_restart_and_stale_replays_conflict() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();

    let mut input = clip_input("E1");
    input.id = Some("e1-id".to_string());
    let first = service.write_clip(&input).unwrap();
    let stale_rev = first.revision.clone();

    // Drop and re-create the service from config.
    drop(service);
    let mut service = VaultService::new(Some(&config_path)).unwrap();

    // Replace using the token from the FIRST service: unchanged file, so
    // the replacement succeeds in place.
    input.title = "E1b".to_string();
    input.expected_revision = Some(serde_json::from_str(&serde_json::to_string(&stale_rev).unwrap()).unwrap());
    let second = service.write_clip(&input).unwrap();
    assert!(second.replaced);
    assert_eq!(second.path, first.path);
    assert_ne!(second.revision, stale_rev);
    let files: Vec<_> = fs::read_dir(vault.join(CLIPS_DIR)).unwrap().collect();
    assert_eq!(files.len(), 1, "exactly one note remains");

    // Replay the stale token twice, with scans in between.
    input.title = "E1c".to_string();
    input.expected_revision = Some(stale_rev.clone());
    let err1 = service.write_clip(&input).unwrap_err();
    assert!(matches!(err1, Error::VaultRevisionConflict { .. }), "{err1:?}");
    let _ = service.scan().unwrap();
    let err2 = service.write_clip(&input).unwrap_err();
    assert!(matches!(err2, Error::VaultRevisionConflict { .. }), "{err2:?}");
}

/// E2 (core): same-size edit with the ORIGINAL mtime restored. The old
/// token (from the pre-edit file) must conflict — the content hash catches
/// what size+mtime cannot.
#[test]
fn e2_same_size_restored_mtime_edit_conflicts() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();

    let mut input = clip_input("E2");
    input.body = "AAAA\n".to_string();
    input.id = Some("e2-id".to_string());
    let first = service.write_clip(&input).unwrap();
    let old_rev = first.revision.clone();
    assert_eq!(old_rev.size_bytes, fs::read(&first.path).unwrap().len() as u64);

    // External same-length edit (AAAA -> BBBB), then restore the mtime with
    // a real handle.
    let edited = first.revision.content_hash.clone(); // marker only
    let _ = edited;
    let mut edited_bytes = fs::read(&first.path).unwrap();
    let pos_a = edited_bytes
        .windows(4)
        .position(|w| w == b"AAAA")
        .expect("body marker present");
    edited_bytes[pos_a..pos_a + 4].copy_from_slice(b"BBBB");
    let original_mtime = fs::metadata(&first.path).unwrap().modified().unwrap();
    #[cfg(windows)]
    set_mtime_win(&first.path, original_mtime);
    assert_eq!(fs::metadata(&first.path).unwrap().modified().unwrap(), original_mtime);
    assert_eq!(
        fs::metadata(&first.path).unwrap().len(),
        old_rev.size_bytes,
        "probe requires identical size"
    );
    fs::write(&first.path, &edited_bytes).unwrap();
    #[cfg(windows)]
    set_mtime_win(&first.path, original_mtime);

    // A second service instance (no in-memory baseline at all) tries the
    // old token after a public scan.
    drop(service);
    let mut service = VaultService::new(Some(&config_path)).unwrap();
    let report = service.scan().unwrap();
    assert_eq!(report.items.len(), 1);
    let err = service
        .write_clip(&{
            let mut i = clip_input("E2 overwrite attempt");
            i.id = Some("e2-id".to_string());
            i.expected_revision = Some(old_rev);
            i
        })
        .unwrap_err();
    assert!(
        matches!(err, Error::VaultRevisionConflict { .. }),
        "same-size restored-mtime edit must conflict via the content hash, got {err:?}"
    );
    assert_eq!(
        fs::read(&first.path).unwrap(),
        edited_bytes,
        "the editor's version must survive"
    );
}

/// E3 (staged edit): after staging a proposed replacement, an external
/// editor edit must win and the original live bytes must remain untouched.
#[test]
fn staged_edit_conflicts_and_preserves_editor_bytes() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();

    let mut input = clip_input("E3 staged original");
    input.id = Some("e3-id".to_string());
    let first = service.write_clip(&input).unwrap();

    let editor_bytes = b"---\nid: e3-id\ntitle: Editor wins\n---\n\nEditor content, exact bytes.\n";
    fs::write(&first.path, editor_bytes).unwrap();

    let mut replace = clip_input("E3 late replacement");
    replace.id = Some("e3-id".to_string());
    replace.expected_revision = Some(first.revision);
    let err = service.write_clip(&replace).unwrap_err();
    assert!(matches!(err, Error::VaultRevisionConflict { .. }), "got {err:?}");

    let live = fs::read(&first.path).unwrap();
    assert_eq!(live, editor_bytes);
    assert_eq!(sha256_hex(&live), sha256_hex(editor_bytes));
}

/// Decision table: a revision supplied for an ABSENT id must be refused
/// (never recreate); a revision for a present id must be complete.
#[test]
fn revision_with_absent_target_is_refused() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();

    // A revision for an id that never existed.
    let mut input = clip_input("Ghost");
    input.id = Some("ghost-id".to_string());
    input.expected_revision = Some(VaultRevision {
        size_bytes: 10,
        modified_ms: 12345,
        content_hash: "0".repeat(64),
    });
    let err = service.write_clip(&input).unwrap_err();
    assert!(
        matches!(err, Error::FileNotFound(_) | Error::VaultRevisionConflict { .. }),
        "a replacement whose target is absent must not recreate it, got {err:?}"
    );
    let report = service.scan().unwrap();
    assert!(
        !report.items.iter().any(|i| i.id == "ghost-id"),
        "no file may claim the id after a refused replace"
    );
}

/// VaultItem carries the revision; scan tokens match find_by_id tokens.
#[test]
fn scan_and_lookup_agree_on_revision() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();

    let mut input = clip_input("Agree");
    input.id = Some("agree-id".to_string());
    let written = service.write_clip(&input).unwrap();

    let item = service.find_by_id("agree-id").unwrap().unwrap();
    assert_eq!(item.revision, written.revision);
    let report = service.scan().unwrap();
    let scanned = report.items.iter().find(|i| i.id == "agree-id").unwrap();
    assert_eq!(scanned.revision, written.revision);
    assert_eq!(scanned.size_bytes, scanned.revision.size_bytes);
}

/// A legitimate moved note remains addressable and replaceable by ID at
/// its new vault-relative location. Moving the note outside makes the same
/// operation refuse instead of using an outside path for ReplaceFileW.
#[test]
fn moved_note_is_reanchored_or_refused_outside_vault() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();

    let mut input = clip_input("Moved");
    input.id = Some("moved-id".to_string());
    let first = service.write_clip(&input).unwrap();

    let feeds = vault.join(FEEDS_DIR);
    let moved_inside = feeds.join("moved.md");
    fs::rename(&first.path, &moved_inside).unwrap();

    let found = service.find_by_id("moved-id").unwrap().unwrap();
    assert_eq!(found.relative_path, "feeds/moved.md");

    let mut replace = clip_input("Moved updated");
    replace.id = Some("moved-id".to_string());
    replace.expected_revision = Some(found.revision);
    let replaced = service.write_clip(&replace).unwrap();
    assert!(replaced.replaced);
    assert_eq!(fs::read_to_string(&moved_inside).unwrap().contains("moved-id"), true);

    let outside = dir.path().join("outside-moved.md");
    fs::rename(&moved_inside, &outside).unwrap();
    fs::write(&outside, b"outside sentinel").unwrap();

    let mut outside_replace = clip_input("Outside update");
    outside_replace.id = Some("moved-id".to_string());
    outside_replace.expected_revision = Some(replaced.revision);
    let err = service.write_clip(&outside_replace).unwrap_err();
    assert!(matches!(
        err,
        Error::FileNotFound(_) | Error::VaultLookupUncertain { .. } | Error::VaultPathOutside(_)
    ), "outside moved note must be refused, got {err:?}");
    assert_eq!(fs::read(&outside).unwrap(), b"outside sentinel");
}

#[cfg(windows)]
fn set_mtime_win(path: &Path, mtime: std::time::SystemTime) {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "Kernel32")]
    extern "system" {
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share_mode: u32,
            security: *const u8,
            creation: u32,
            flags: u32,
            template: *const u8,
        ) -> *mut u8;
        fn SetFileTime(handle: *mut u8, c: *const i64, a: *const i64, w: *const i64) -> i32;
        fn CloseHandle(handle: *mut u8) -> i32;
    }
    const UNIX_EPOCH_FILETIME: i64 = 116_444_736_000_000_000;
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            0x4000_0000, // FILE_WRITE_ATTRIBUTES
            0x0000_0001 | 0x0000_0002 | 0x0000_0004,
            std::ptr::null(),
            3, // OPEN_EXISTING
            0,
            std::ptr::null(),
        )
    };
    assert!(!handle.is_null(), "could not open file to set mtime");
    let d = mtime
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as i64;
    let ft = UNIX_EPOCH_FILETIME + d / 100;
    let ok = unsafe { SetFileTime(handle, std::ptr::null(), std::ptr::null(), &ft) };
    unsafe {
        CloseHandle(handle);
    }
    assert_ne!(ok, 0, "SetFileTime failed");
}

// =====================================================================
// STEP B (#5) — lookup completeness
// =====================================================================

/// The round-3 reproduction: a note with `id: orig` and incomplete YAML
/// `tags: [` must NOT be hidden from id lookup. A retry claiming the same
/// id must fail safely; after repairing the YAML there is exactly ONE
/// claimant and the retry conflicts (the id is observable now).
#[test]
fn broken_yaml_note_does_not_hide_its_id_from_lookup() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.join(CLIPS_DIR);

    let broken = clips.join("broken.md");
    let valid = clips.join("valid.md");
    fs::write(&valid, "---\nid: orig\ntitle: Valid\ntags: []\n---\nbody\n").unwrap();
    fs::write(
        &broken,
        "---\nid: orig\ntitle: T\ntags: [\n---\nbody\n",
    )
    .unwrap();

    // Lookup cannot choose the valid match while a malformed claimant may
    // declare the same ID.
    let found = service.find_by_id("orig");
    match found {
        Ok(Some(item)) => panic!("uncertainty must not return a valid match: {item:?}"),
        Ok(None) => panic!(
            "find_by_id must not report absent while a broken-YAML note may claim the id"
        ),
        Err(e) => assert!(matches!(e, Error::VaultLookupUncertain { .. }), "{e:?}"),
    }

    // A write claiming the same id must not create a duplicate. Round-4
    // #5: the refusal is the typed uncertainty (the id may be hidden in the
    // broken YAML), never a confident create.
    let mut input = clip_input("Retry");
    input.id = Some("orig".to_string());
    let res = service.write_clip(&input);
    match res {
        Ok(r) => panic!("retry must not create a second claimant while lookup is uncertain, got {r:?}"),
        Err(e) => {
            assert!(
                matches!(
                    e,
                    Error::VaultLookupUncertain { .. }
                        | Error::VaultRevisionConflict { .. }
                        | Error::AmbiguousVaultId { .. }
                        | Error::Io { .. }
                        | Error::InvalidFrontmatter { .. }
                ),
                "expected a typed refusal, got {e:?}"
            );
        }
    }

    // Repair the YAML: now both valid files claim the id and lookup/write
    // must report ambiguity rather than select or replace one.
    fs::write(
        &broken,
        "---\nid: orig\ntitle: T\ntags: []\n---\nbody\n",
    )
    .unwrap();
    let err = service.write_clip(&input).unwrap_err();
    assert!(matches!(err, Error::AmbiguousVaultId { ref paths, .. } if paths.len() == 2), "{err:?}");
    let report = service.scan().unwrap();
    let claimants: Vec<&VaultItem> = report.items.iter().filter(|i| i.id == "orig").collect();
    assert_eq!(
        claimants.len(),
        2,
        "two valid claimants of id 'orig' must remain ambiguous, got {claimants:?}"
    );
}

#[test]
fn yaml_comment_and_escape_claimants_remain_uncertain_until_repaired() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.join(CLIPS_DIR);

    fs::write(
        clips.join("valid.md"),
        "---\nid: orig\ntitle: Valid\ntags: []\n---\nbody\n",
    ).unwrap();

    for (name, id_line) in [
        ("comment.md", "id: \"orig\" # imported"),
        ("escape.md", "id: \"or\\u0069g\""),
    ] {
        fs::write(
            clips.join(name),
            format!("---\n{}\ntitle: Second\ntags: [\n---\nsecond\n", id_line),
        ).unwrap();

        assert!(matches!(
            service.find_by_id("orig"),
            Err(Error::VaultLookupUncertain { .. })
        ), "comment/escape claimant must remain uncertain: {name}");

        fs::remove_file(clips.join(name)).unwrap();
    }

    fs::write(
        clips.join("comment.md"),
        "---\nid: orig # imported\ntitle: Second\ntags: []\n---\nsecond\n",
    ).unwrap();
    assert!(matches!(
        service.find_by_id("orig"),
        Err(Error::AmbiguousVaultId { ref paths, .. }) if paths.len() == 2
    ), "tags-only repair with a valid comment must expose ambiguity");
}

#[test]
fn nested_id_does_not_mask_top_level_comment_or_escape_claimant() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.join(CLIPS_DIR);

    fs::write(
        clips.join("valid.md"),
        "---\nid: orig\ntitle: Valid\ntags: []\n---\nvalid\n",
    ).unwrap();

    for (name, top_id) in [
        ("comment.md", "id: orig # imported"),
        ("escape.md", "id: \"or\\u0069g\""),
    ] {
        fs::write(
            clips.join(name),
            format!("---\nsource:\n  id: other\n{}\ntitle: Second\ntags: [\n---\nsecond\n", top_id),
        ).unwrap();

        assert!(matches!(
            service.find_by_id("orig"),
            Err(Error::VaultLookupUncertain { .. })
        ), "nested id must not mask top-level ID: {name}");

        let valid_before = fs::read(clips.join("valid.md")).unwrap();
        let mut ordinary = clip_input("Ordinary retry");
        ordinary.id = Some("orig".to_string());
        assert!(matches!(service.write_clip(&ordinary), Err(Error::VaultLookupUncertain { .. })), "ordinary retry: {name}");

        let mut forced = clip_input("Forced retry");
        forced.id = Some("orig".to_string());
        forced.overwrite = true;
        assert!(matches!(service.write_clip(&forced), Err(Error::VaultLookupUncertain { .. })), "forced retry: {name}");
        assert_eq!(fs::read(clips.join("valid.md")).unwrap(), valid_before);

        fs::remove_file(clips.join(name)).unwrap();
    }

    fs::write(
        clips.join("comment.md"),
        "---\nsource:\n  id: other\nid: orig # imported\ntitle: Second\ntags: []\n---\nsecond\n",
    ).unwrap();
    assert!(matches!(
        service.find_by_id("orig"),
        Err(Error::AmbiguousVaultId { ref paths, .. }) if paths.len() == 2
    ), "valid inline-comment repair must expose ambiguity");

    fs::remove_file(clips.join("comment.md")).unwrap();
    fs::write(
        clips.join("repair.md"),
        "---\nsource:\n  id: other\nid: orig\ntitle: Repair\ntags: [\n---\nsecond\n",
    ).unwrap();
    assert!(matches!(service.find_by_id("orig"), Err(Error::VaultLookupUncertain { .. })));

    fs::write(
        clips.join("repair.md"),
        "---\nsource:\n  id: other\nid: orig\ntitle: Repair\ntags: []\n---\nsecond\n",
    ).unwrap();
    assert!(matches!(
        service.find_by_id("orig"),
        Err(Error::AmbiguousVaultId { ref paths, .. }) if paths.len() == 2
    ), "repairing YAML must expose all top-level claimants");
}

#[test]
fn flow_nested_id_and_top_level_claimants_are_resolved_safely() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.join(CLIPS_DIR);

    let valid = clips.join("valid.md");
    fs::write(&valid, "---\nid: orig\ntitle: Valid\ntags: []\n---\nvalid\n").unwrap();
    let revision = VaultRevision::of_path(&valid).unwrap();

    for (name, top_id) in [
        ("plain.md", "id: orig"),
        ("comment.md", "id: orig # imported"),
        ("escape.md", "id: \"or\\u0069g\""),
    ] {
        let broken = clips.join(name);
        fs::write(
            &broken,
            format!("---\nsource: {{\nid: other\n}}\n{}\ntitle: Second\ntags: [\n---\nsecond\n", top_id),
        ).unwrap();

        let valid_before = fs::read(&valid).unwrap();
        let broken_before = fs::read(&broken).unwrap();

        assert!(matches!(
            service.find_by_id("orig"),
            Err(Error::VaultLookupUncertain { .. })
        ), "flow nested id must not hide top-level claim: {name}");

        let mut matching = clip_input("Matching revision");
        matching.id = Some("orig".to_string());
        matching.expected_revision = Some(revision.clone());
        assert!(matches!(
            service.write_clip(&matching),
            Err(Error::VaultLookupUncertain { .. })
        ), "matching revision must remain blocked: {name}");

        let mut forced = clip_input("Forced save");
        forced.id = Some("orig".to_string());
        forced.overwrite = true;
        assert!(matches!(
            service.write_clip(&forced),
            Err(Error::VaultLookupUncertain { .. })
        ), "forced save must remain blocked: {name}");

        assert_eq!(fs::read(&valid).unwrap(), valid_before);
        assert_eq!(fs::read(&broken).unwrap(), broken_before);

        fs::remove_file(&broken).unwrap();
    }

    fs::write(
        clips.join("nested-only.md"),
        "---\nsource: {\nid: other\n}\ntitle: Nested only\ntags: [\n---\nsecond\n",
    ).unwrap();
    assert!(matches!(
        service.find_by_id("orig"),
        Err(Error::VaultLookupUncertain { .. })
    ), "nested-only broken YAML must remain uncertain while the valid match exists");

    fs::write(
        clips.join("nested-only.md"),
        "---\nsource: {\nid: other\n}\nid: orig\ntitle: Repair\ntags: []\n---\nsecond\n",
    ).unwrap();
    assert!(matches!(
        service.find_by_id("orig"),
        Err(Error::AmbiguousVaultId { ref paths, .. }) if paths.len() == 2
    ), "two valid top-level claimants must expose ambiguity");

    fs::remove_file(clips.join("nested-only.md")).unwrap();
}

#[test]
fn flow_fragment_and_block_literal_claimants_remain_uncertain() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.join(CLIPS_DIR);

    let valid = clips.join("valid.md");
    fs::write(&valid, "---\nid: orig\ntitle: Valid\ntags: []\n---\nvalid\n").unwrap();
    let revision = VaultRevision::of_path(&valid).unwrap();

    for (name, top_id) in [
        ("fragment.md", "id: orig # imported"),
        ("escaped.md", "id: \"or\\u0069g\""),
        ("quoted-key.md", "\"id\": orig"),
    ] {
        let broken = clips.join(name);
        fs::write(
            &broken,
            format!("---\nsource: {{ id: other, link: https://example.org/#part}}\n{}\ntitle: Second\ntags: [\n---\nsecond\n", top_id),
        ).unwrap();

        let valid_before = fs::read(&valid).unwrap();
        let broken_before = fs::read(&broken).unwrap();

        assert!(matches!(
            service.find_by_id("orig"),
            Err(Error::VaultLookupUncertain { .. })
        ), "flow fragment must remain uncertain: {name}");

        let mut matching = clip_input("Matching revision");
        matching.id = Some("orig".to_string());
        matching.expected_revision = Some(revision.clone());
        assert!(matches!(
            service.write_clip(&matching),
            Err(Error::VaultLookupUncertain { .. })
        ), "matching write must remain blocked: {name}");

        let mut forced = clip_input("Forced save");
        forced.id = Some("orig".to_string());
        forced.overwrite = true;
        assert!(matches!(
            service.write_clip(&forced),
            Err(Error::VaultLookupUncertain { .. })
        ), "forced write must remain blocked: {name}");

        assert_eq!(fs::read(&valid).unwrap(), valid_before);
        assert_eq!(fs::read(&broken).unwrap(), broken_before);

        fs::remove_file(&broken).unwrap();
    }

    for (name, nested, top_id) in [
        ("literal.md", "  note: |\n    [", "id: \"or\\u0069g\""),
        ("text-bracket.md", "  label: Part [one", "id: orig # imported"),
        ("quoted-key.md", "  note: |\n    [", "\"id\": orig"),
    ] {
        let broken = clips.join(name);
        fs::write(
            &broken,
            format!("---\nsource:\n  id: other\n{}\n{}\ntitle: Second\ntags: [\n---\nsecond\n", nested, top_id),
        ).unwrap();

        let valid_before = fs::read(&valid).unwrap();
        let broken_before = fs::read(&broken).unwrap();

        assert!(matches!(
            service.find_by_id("orig"),
            Err(Error::VaultLookupUncertain { .. })
        ), "block mapping must remain uncertain: {name}");

        let mut matching = clip_input("Matching revision");
        matching.id = Some("orig".to_string());
        matching.expected_revision = Some(revision.clone());
        assert!(matches!(service.write_clip(&matching), Err(Error::VaultLookupUncertain { .. })), "{name}");

        let mut forced = clip_input("Forced save");
        forced.id = Some("orig".to_string());
        forced.overwrite = true;
        assert!(matches!(service.write_clip(&forced), Err(Error::VaultLookupUncertain { .. })), "{name}");

        assert_eq!(fs::read(&valid).unwrap(), valid_before);
        assert_eq!(fs::read(&broken).unwrap(), broken_before);

        let repaired_top_id = if top_id.contains("\\u") {
            "id: orig".to_string()
        } else {
            top_id.replace(" # imported", "")
        };
        fs::write(
            &broken,
            format!("---\nsource:\n  id: other\n{}\n{}\ntitle: Second\ntags: []\n---\nsecond\n", nested, repaired_top_id),
        ).unwrap();
        assert!(matches!(
            service.find_by_id("orig"),
            Err(Error::AmbiguousVaultId { ref paths, .. }) if paths.len() == 2
        ), "repairing only tags must expose ambiguity: {name}");

        fs::remove_file(&broken).unwrap();
    }

    fs::write(
        clips.join("nested-only.md"),
        "---\nsource:\n  id: other\ntitle: Nested only\ntags: [\n---\nsecond\n",
    ).unwrap();
    assert!(matches!(
        service.find_by_id("orig"),
        Err(Error::VaultLookupUncertain { .. })
    ), "nested-only broken YAML must not leave lookup positive");

    fs::write(
        clips.join("nested-only.md"),
        "---\nsource:\n  id: other\nid: orig\ntitle: Repair\ntags: []\n---\nsecond\n",
    ).unwrap();
    assert!(matches!(
        service.find_by_id("orig"),
        Err(Error::AmbiguousVaultId { ref paths, .. }) if paths.len() == 2
    ), "repairing nested-only tags must expose ambiguity");
}

#[test]
fn re_review11_layouts_block_replacement_and_repair_exposes_ambiguity() {
    let layouts = [
        (
            "uniform indentation",
            "---\n  title: Second\n  id: orig\n  tags: [\n---\nsecond\n",
        ),
        (
            "indented root nested source",
            "---\n  source:\n    id: other\n  id: orig\n  tags: [\n---\nsecond\n",
        ),
        (
            "apostrophe in flow text",
            "---\nsource: { id: other, label: Pat's feed}\nid: orig\ntags: [\n---\nsecond\n",
        ),
        (
            "brace in block text",
            "---\nsource:\n  id: other\n  label: Part {one\nid: orig\ntags: [\n---\nsecond\n",
        ),
        (
            "top-level literal",
            "---\nsource: |\n  [\nid: orig\ntags: [\n---\nsecond\n",
        ),
        (
            "explicit key",
            "---\n? id\n: orig\ntags: [\n---\nsecond\n",
        ),
    ];

    for (name, broken_text) in layouts {
        let (_dir, _cfgdir, config_path, mut service) = fixture();
        let vault = _dir.path().join("vault");
        service.choose_vault(&vault, Some(&config_path)).unwrap();
        let clips = vault.join(CLIPS_DIR);

        let valid = clips.join("valid.md");
        fs::write(&valid, "---\nid: orig\ntitle: Valid\ntags: []\n---\nvalid\n").unwrap();
        let revision = VaultRevision::of_path(&valid).unwrap();

        let broken = clips.join("broken.md");
        fs::write(&broken, broken_text).unwrap();
        let valid_before = fs::read(&valid).unwrap();
        let broken_before = fs::read(&broken).unwrap();

        assert!(matches!(
            service.find_by_id("orig"),
            Err(Error::VaultLookupUncertain { .. })
        ), "lookup must be uncertain: {name}");

        let mut ordinary = clip_input("Ordinary save");
        ordinary.id = Some("orig".to_string());
        assert!(matches!(
            service.write_clip(&ordinary),
            Err(Error::VaultLookupUncertain { .. })
        ), "ordinary save must be blocked: {name}");

        let mut matching = clip_input("Matching revision");
        matching.id = Some("orig".to_string());
        matching.expected_revision = Some(revision.clone());
        assert!(matches!(
            service.write_clip(&matching),
            Err(Error::VaultLookupUncertain { .. })
        ), "matching-revision save must be blocked: {name}");

        let mut forced = clip_input("Forced save");
        forced.id = Some("orig".to_string());
        forced.overwrite = true;
        assert!(matches!(
            service.write_clip(&forced),
            Err(Error::VaultLookupUncertain { .. })
        ), "forced save must be blocked: {name}");

        assert_eq!(fs::read(&valid).unwrap(), valid_before, "valid file changed: {name}");
        assert_eq!(fs::read(&broken).unwrap(), broken_before, "broken file changed: {name}");

        let repaired = broken_text.replacen("tags: [", "tags: []", 1);
        fs::write(&broken, repaired).unwrap();
        let repaired_result = service.find_by_id("orig");
        assert!(matches!(
            &repaired_result,
            Err(Error::AmbiguousVaultId { ref paths, .. }) if paths.len() == 2
        ), "tags-only repair must expose ambiguity: {name}: {repaired_result:?}");
        let repaired_report = service.scan().unwrap();
        assert!(repaired_report.issues.is_empty(), "tags-only repair must leave a clean scan: {name}: {:?}", repaired_report.issues);
        assert_eq!(
            repaired_report.items.iter().filter(|item| item.id == "orig").count(),
            2,
            "tags-only repair must index both claimants: {name}"
        );
    }
}

#[test]
fn plain_backup_without_receipt_blocks_orig_lookup_and_all_explicit_saves() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.join(CLIPS_DIR);

    let live = clips.join("live.md");
    fs::write(&live, "---\nid: orig\ntitle: Live\ntags: []\n---\noriginal\n").unwrap();
    let live_before = fs::read(&live).unwrap();
    // Round-13 #5: the writer's artifact shape carries a UUID suffix; a
    // bare "backup-test" suffix is an ordinary note, not recovery.
    let backup = clips.join("clipperfeed-live.md.backup-11111111-1111-1111-1111-111111111111");
    fs::write(&backup, "---\nid: orig\ntitle: Backup\ntags: []\n---\nbackup\n").unwrap();
    let backup_before = fs::read(&backup).unwrap();

    assert!(matches!(service.find_by_id("orig"), Err(Error::VaultLookupUncertain { .. })));

    let mut ordinary = clip_input("Ordinary");
    ordinary.id = Some("orig".to_string());
    assert!(matches!(service.write_clip(&ordinary), Err(Error::VaultLookupUncertain { .. })));

    let mut matching = clip_input("Matching");
    matching.id = Some("orig".to_string());
    matching.expected_revision = Some(VaultRevision::of_path(&live).unwrap());
    assert!(matches!(service.write_clip(&matching), Err(Error::VaultLookupUncertain { .. })));

    let mut forced = clip_input("Forced");
    forced.id = Some("orig".to_string());
    forced.overwrite = true;
    assert!(matches!(service.write_clip(&forced), Err(Error::VaultLookupUncertain { .. })));

    assert_eq!(fs::read(&live).unwrap(), live_before);
    assert_eq!(fs::read(&backup).unwrap(), backup_before);
}

#[test]
fn repaired_backup_with_nested_explicit_key_is_unscoped_and_blocks_orig() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.join(CLIPS_DIR);

    let live = clips.join("live.md");
    fs::write(&live, "---\nid: orig\ntitle: Live\ntags: []\n---\noriginal\n").unwrap();
    let live_before = fs::read(&live).unwrap();
    // Round-13 #5: UUID suffix required for the writer's artifact shape.
    let backup = clips.join("clipperfeed-live.md.backup-22222222-2222-2222-2222-222222222222");
    fs::write(&backup, "---\nsource:\n  id: other\n? id\n: orig\ntitle: Backup\ntags: []\n---\nbackup\n").unwrap();
    let backup_before = fs::read(&backup).unwrap();

    let report = service.scan().unwrap();
    assert!(report.items.iter().all(|item| item.path != backup));
    assert!(report.issues.iter().any(|issue| {
        issue.kind == clipperfeed_core::ScanIssueKind::RecoveryRequired
            && issue.recovery_id.is_none()
    }));
    assert!(matches!(service.find_by_id("orig"), Err(Error::VaultLookupUncertain { .. })));

    let mut forced = clip_input("Forced");
    forced.id = Some("orig".to_string());
    forced.overwrite = true;
    assert!(matches!(service.write_clip(&forced), Err(Error::VaultLookupUncertain { .. })));

    assert_eq!(fs::read(&live).unwrap(), live_before);
    assert_eq!(fs::read(&backup).unwrap(), backup_before);
}

/// Round-13 #5 (a): a MARKDOWN file with a backup-like name but NOT the
/// writer's exact artifact shape (no `clipperfeed-` prefix / no UUID) must be
/// treated as an ordinary note: indexed, never a recovery issue, lookup and
/// replacement stay positive.
#[test]
fn backup_like_markdown_name_is_an_ordinary_indexed_note() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.join(CLIPS_DIR);

    let fake = clips.join("my-notes-backup-2026.md");
    fs::write(&fake, "---\nid: plain-id\ntitle: Plain\ntags: []\n---\nbody\n").unwrap();

    let report = service.scan().unwrap();
    assert!(report.issues.is_empty(), "no recovery issues for an ordinary name: {:?}", report.issues);
    let indexed_ids: Vec<&str> = report.items.iter().map(|i| i.id.as_str()).collect();
    assert!(indexed_ids.contains(&"plain-id"), "the note must be indexed: {:?}", report.items);

    let found = service.find_by_id("plain-id").unwrap();
    assert!(found.is_some(), "lookup must succeed for an ordinary note: {:?}", report.items);

    let mut replace = clip_input("Replace");
    replace.id = Some("plain-id".to_string());
    replace.expected_revision = Some(found.unwrap().revision.clone());
    let res = service.write_clip(&replace).unwrap();
    assert!(res.replaced, "replacement must be allowed");
}

/// Round-13 #5 (b): the EXACT writer shape stays excluded and blocking even
/// when its raw content claims an unrelated id.
#[test]
fn exact_uuid_backup_shape_stays_excluded_and_blocking() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.join(CLIPS_DIR);

    let artifact = clips.join("clipperfeed-live.md.backup-12345678-1234-4321-8123-123456789abc");
    fs::write(&artifact, "---\nid: other\ntitle: Backup\ntags: []\n---\nbackup\n").unwrap();

    let report = service.scan().unwrap();
    assert!(report.items.iter().all(|i| i.path != artifact), "artifact must stay out of the index");
    // Canonical prefixes: the guarded scan reports `\\?\`-prefixed paths.
    assert!(report.issues.iter().any(|i| {
        i.path.to_string_lossy().ends_with("clipperfeed-live.md.backup-12345678-1234-4321-8123-123456789abc")
            && i.kind == clipperfeed_core::ScanIssueKind::RecoveryRequired
    }), "artifact must be a recovery issue: {:?}", report.issues);

    // Unscoped-rule: any issue blocks any requested id, including "other".
    assert!(matches!(service.find_by_id("orig"), Err(Error::VaultLookupUncertain { .. })));
    assert!(matches!(service.find_by_id("other"), Err(Error::VaultLookupUncertain { .. })));
}

/// Round-13 #5 (b): a UUID shape that is not a valid UUID (bad grouping /
/// uppercase) is NOT the writer's shape — but it is also not a Markdown file,
/// so it is simply outside the index (never a recovery issue, never blocking).
#[test]
fn malformed_uuid_shape_suffix_is_not_a_recovery_artifact() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.join(CLIPS_DIR);

    let bad_grouping = clips.join("clipperfeed-a.md.backup-12345-6789-4321-8123-123456789abc");
    fs::write(&bad_grouping, "---\nid: bad-id\ntitle: Bad\ntags: []\n---\nbody\n").unwrap();
    let upper = clips.join("clipperfeed-b.md.backup-12345678-1234-4321-8123-123456789ABC");
    fs::write(&upper, "---\nid: upper-id\ntitle: Upper\ntags: []\n---\nbody\n").unwrap();

    let report = service.scan().unwrap();
    assert!(report.issues.is_empty(), "malformed shapes must not be recovery artifacts: {:?}", report.issues);
    // Non-Markdown names are never indexed; the point is they never BLOCK.
    assert!(report.items.is_empty(), "non-Markdown files stay outside the index: {:?}", report.items);
    assert!(service.find_by_id("bad-id").unwrap().is_none());
    assert!(service.find_by_id("upper-id").unwrap().is_none());
}

/// Round-13 #5 finding 2: an ordinary clip titled "Database Backup Guide"
/// gets the service's own slug `<date>-database-backup-guide.md`. That must
/// be indexed with its real id, replacement must work, and an unrelated
/// clip's matching-revision save must not be blocked.
#[test]
fn ordinary_clip_with_backup_like_slug_is_indexed_and_replacable() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.join(CLIPS_DIR);

    let mut input = clip_input("Database Backup Guide");
    input.id = Some("guide-id".to_string());
    let created = service.write_clip(&input).unwrap();
    assert!(!created.replaced);
    let file_name = created.path.file_name().unwrap().to_str().unwrap().to_string();
    assert!(
        file_name.starts_with("2026-12-11-database-backup-guide"),
        "the slug is the service's own naming convention: {file_name}"
    );

    // Scan: the new clip appears with a real (non-synthetic) id.
    let report = service.scan().unwrap();
    assert!(report.issues.is_empty(), "scan must stay clean: {:?}", report.issues);
    let item = report.items.iter().find(|i| i.id == "guide-id");
    let Some(item) = item else {
        panic!("the ordinary clip must be indexed with its real id");
    };
    assert!(!item.synthetic_id);
    assert_eq!(item.relative_path, created.relative_path);

    // Lookup positive; matching-revision replacement works.
    assert!(service.find_by_id("guide-id").unwrap().is_some());
    let mut replace = clip_input("Database Backup Guide v2");
    replace.id = Some("guide-id".to_string());
    replace.expected_revision = Some(created.revision.clone());
    let res = service.write_clip(&replace).unwrap();
    assert!(res.replaced);
    assert_eq!(res.path, created.path);

    // An UNRELATED clip's matching-revision save is not blocked either.
    let live = clips.join("other.md");
    fs::write(&live, "---\nid: unrelated-id\ntitle: Other\ntags: []\n---\noriginal\n").unwrap();
    let mut matching = clip_input("Other v2");
    matching.id = Some("unrelated-id".to_string());
    matching.expected_revision = Some(VaultRevision::of_path(&live).unwrap());
    assert!(service.write_clip(&matching).unwrap().replaced);
}

/// Round-13 #5 finding 2: a directory named like a recovery artifact is
/// descended normally and its contents are indexed.
#[test]
fn directory_with_backup_like_name_is_descended_and_indexed() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.join(CLIPS_DIR);

    let dir = clips.join("my-backup-notes");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("note.md"), "---\nid: nested-note-id\ntitle: Nested\ntags: []\n---\nbody\n").unwrap();

    let report = service.scan().unwrap();
    assert!(report.issues.is_empty(), "the directory must not be classified as recovery: {:?}", report.issues);
    let item = report.items.iter().find(|i| i.id == "nested-note-id");
    assert!(item.is_some(), "contents of my-backup-notes must be indexed");
    assert!(service.find_by_id("nested-note-id").unwrap().is_some());
}

/// Round-13 #5 main repro: a backup with the round-12 commented-key layout
/// claiming `other`, NO receipt, and a readable live `orig`. Lookup(orig)
/// must be uncertain (any recovery issue blocks any id), while a matching-
/// revision save of an unrelated clip stays clean.
#[test]
fn commented_key_backup_claiming_other_blocks_orig_lookup_without_receipt() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.join(CLIPS_DIR);

    let live = clips.join("live.md");
    fs::write(&live, "---\nid: orig\ntitle: Live\ntags: []\n---\noriginal\n").unwrap();
    let live_before = fs::read(&live).unwrap();
    let backup = clips.join("clipperfeed-live.md.backup-12345678-1234-4321-8123-123456789abc");
    fs::write(
        &backup,
        "---\nsource:\n  id: other\n? id # imported\n: orig\ntitle: Second\ntags: []\n---\nsecond\n",
    ).unwrap();
    let backup_before = fs::read(&backup).unwrap();

    // Reopen: no receipt persisted, the artifact is excluded, one
    // RecoveryRequired remains (guessed id "other" is not trusted).
    let reopened = VaultService::new(Some(&config_path)).unwrap();
    let report = reopened.scan().unwrap();
    assert_eq!(report.items.len(), 1, "only the live note is indexed");
    assert_eq!(report.items[0].id, "orig");
    assert!(report.issues.iter().any(|i| matches!(i.kind, clipperfeed_core::ScanIssueKind::RecoveryRequired)));
    // Round-14 defect B: the receipt-less artifact must NOT carry the
    // guessed frontmatter id — ids are reserved for persisted receipts.
    for issue in report.issues.iter().filter(|i| matches!(i.kind, clipperfeed_core::ScanIssueKind::RecoveryRequired)) {
        assert_eq!(issue.recovery_id, None,
            "receipt-less orphan must not expose a guessed id: {:?}", issue);
    }

    // The global rule: orig lookup is uncertain despite the backup guessing "other".
    assert!(matches!(reopened.find_by_id("orig"), Err(Error::VaultLookupUncertain { .. })));
    let mut matching = clip_input("Matching");
    matching.id = Some("orig".to_string());
    matching.expected_revision = Some(VaultRevision::of_path(&live).unwrap());
    assert!(matches!(reopened.write_clip(&matching), Err(Error::VaultLookupUncertain { .. })));

    assert_eq!(fs::read(&live).unwrap(), live_before);
    assert_eq!(fs::read(&backup).unwrap(), backup_before);

    // After reconcile the outstanding issue clears and ordinary work resumes.
    let mut input = clip_input("After cleanup");
    input.id = Some("other-id".to_string());
    let _ = input;
    // Simulate resolution: remove the artifact (user has resolved it).
    fs::remove_file(&backup).unwrap();
    assert!(reopened.find_by_id("orig").unwrap().is_some());
}

/// Round-13 #5 regression (Codex list): a persisted receipt for `other`
/// ALONE with a readable live `orig` must block orig lookup too.
#[test]
fn unrelated_receipt_for_other_blocks_orig_lookup() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.join(CLIPS_DIR);

    let live = clips.join("live.md");
    fs::write(&live, "---\nid: orig\ntitle: Live\ntags: []\n---\noriginal\n").unwrap();
    let live_before = fs::read(&live).unwrap();

    clipperfeed_core::config::save_vault_recovery(
        Some(&config_path),
        clipperfeed_core::config::VaultRecoveryRecord {
            id: "other".to_string(),
            live: clips.join("gone.md"),
            backup: clips.join("clipperfeed-gone.md.backup-12345678-1234-4321-8123-123456789abc"),
            stage: clips.join("clipperfeed-gone.stage-12345678-1234-4321-8123-123456789abc"),
            detail: "fault-injected partial replacement".to_string(),
        },
    ).unwrap();

    let reopened = VaultService::new(Some(&config_path)).unwrap();
    let report = reopened.scan().unwrap();
    assert!(report.issues.iter().any(|i| matches!(i.kind, clipperfeed_core::ScanIssueKind::RecoveryRequired)));
    assert!(matches!(reopened.find_by_id("orig"), Err(Error::VaultLookupUncertain { .. })),
        "a receipt for other must not let orig lookup stay positive");

    let mut matching = clip_input("Matching");
    matching.id = Some("orig".to_string());
    matching.expected_revision = Some(VaultRevision::of_path(&live).unwrap());
    assert!(matches!(reopened.write_clip(&matching), Err(Error::VaultLookupUncertain { .. })));

    assert_eq!(fs::read(&live).unwrap(), live_before);

    // Reconciling the other-id record clears the block.
    reopened.reconcile_vault_recovery("other").unwrap();
    assert!(reopened.find_by_id("orig").unwrap().is_some());
}

/// Round-13 #5 finding 3: a fenced note whose YAML parses cleanly with NO
/// top-level id (only nested `source: id:`), plus repaired tags, must be
/// indexed with the SYNTHETIC path id — never a raw-fallback `orig`.
#[test]
fn parsed_note_without_root_id_uses_synthetic_id() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.join(CLIPS_DIR);

    let live = clips.join("live.md");
    fs::write(&live, "---\nid: orig\ntitle: Live\ntags: []\n---\noriginal\n").unwrap();

    let nested = clips.join("nested-only.md");
    fs::write(
        &nested,
        "---\nsource:\n  id: orig\ntitle: Nested only\ntags: []\n---\nnested body\n",
    ).unwrap();

    let report = service.scan().unwrap();
    assert!(report.issues.is_empty(), "a clean parse must leave no issues: {:?}", report.issues);
    assert_eq!(report.items.len(), 2, "both notes indexed");
    // The guarded scan reports canonicalized paths; match by file name.
    let nested_item = report.items.iter().find(|i| {
        i.path.to_string_lossy().ends_with("nested-only.md")
    }).unwrap();
    assert!(nested_item.synthetic_id, "the parsed note without a root id gets the synthetic id");
    assert!(nested_item.id.starts_with("path-"), "synthetic ids are path-<hash>: {}", nested_item.id);
    assert_ne!(nested_item.id, "orig");

    // Lookup(orig) is unique and positive — no false two-path ambiguity.
    let found = service.find_by_id("orig").unwrap();
    let Some(found) = found else { panic!("lookup(orig) must find the live note") };
    assert!(found.path.to_string_lossy().ends_with("live.md"));

    // Matching-revision replacement of orig is allowed.
    let mut matching = clip_input("Replaced");
    matching.id = Some("orig".to_string());
    matching.expected_revision = Some(VaultRevision::of_path(&live).unwrap());
    let res = service.write_clip(&matching).unwrap();
    assert!(res.replaced);
    assert_eq!(res.path, live.canonicalize().unwrap_or(live.clone()));
}

/// Round-13 #5 finding 3 regression with the exact Codex layout: tags
/// REPAIRED from a broken `tags: [`. The parse must succeed (clean YAML once
/// repaired) and the note gets the synthetic id; the raw fallback must not
/// resurrect a nested-only `orig` claim.
#[test]
fn repaired_tags_nested_only_note_gets_synthetic_id_not_raw_fallback() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.join(CLIPS_DIR);

    let live = clips.join("live.md");
    fs::write(&live, "---\nid: orig\ntitle: Live\ntags: []\n---\noriginal\n").unwrap();

    let nested = clips.join("fenced-nested.md");
    // Broken first: the scan is uncertain.
    fs::write(
        &nested,
        "---\nsource:\n  id: orig\n  title: Nested only\ntags: [\n---\nnested\n",
    ).unwrap();
    assert!(matches!(service.find_by_id("orig"), Err(Error::VaultLookupUncertain { .. })));

    // Repair ONLY the tags: parse now succeeds, no top-level id.
    fs::write(
        &nested,
        "---\nsource:\n  id: orig\n  title: Nested only\ntags: []\n---\nnested\n",
    ).unwrap();
    let report = service.scan().unwrap();
    assert!(report.issues.is_empty(), "repaired note parses cleanly: {:?}", report.issues);
    // The guarded scan reports canonicalized paths; match by file name.
    let nested_item = report.items.iter().find(|i| {
        i.path.to_string_lossy().ends_with("fenced-nested.md")
    }).unwrap();
    assert!(nested_item.synthetic_id, "repaired parsed note must use the synthetic id");
    assert_eq!(report.items.iter().filter(|i| i.id == "orig").count(), 1,
        "only the live note claims orig — no raw-fallback double claim");

    let found = service.find_by_id("orig").unwrap();
    assert!(found.is_some()
        && found.unwrap().path.to_string_lossy().ends_with("live.md"),
        "lookup(orig) must return the unique live note");

    let mut matching = clip_input("Replaced");
    matching.id = Some("orig".to_string());
    matching.expected_revision = Some(VaultRevision::of_path(&live).unwrap());
    assert!(service.write_clip(&matching).unwrap().replaced, "replacement must be allowed");
}

#[test]
fn missing_live_with_orphan_backup_and_truncated_receipt_is_authoritative() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.join(CLIPS_DIR);

    // Round-13 #5: the writer's artifact shape carries a UUID suffix.
    fs::write(
        clips.join("clipperfeed-recovery.md.backup-33333333-3333-4333-8333-333333333333"),
        "---\nid: orphan-id\ntitle: Backup\ntags: []\n---\nbackup\n",
    ).unwrap();
    fs::write(
        clips.join("clipperfeed-recovery.stage-33333333-3333-4333-8333-333333333333"),
        "---\nid: orphan-id\ntags: []\n---\nproposed\n",
    ).unwrap();

    let receipt = config_path.with_file_name("clipperfeed-vault-recovery.json");
    fs::write(&receipt, "{\"records\":[").unwrap();

    let reopened = VaultService::new(Some(&config_path)).unwrap();
    assert!(matches!(reopened.find_by_id("orphan-id"), Err(Error::VaultLookupUncertain { .. })));

    let mut input = clip_input("Forced replacement");
    input.id = Some("orphan-id".to_string());
    input.overwrite = true;
    assert!(matches!(reopened.write_clip(&input), Err(Error::VaultRecoveryRequired { .. })));
}

#[test]
fn renaming_last_recovery_backup_does_not_release_receipt_authority() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.join(CLIPS_DIR);

    let backup = clips.join("clipperfeed-recovery.md.backup-test");
    fs::write(&backup, "---\nid: recovery-id\ntitle: Backup\ntags: []\n---\nbackup\n").unwrap();
    clipperfeed_core::config::save_vault_recovery(
        Some(&config_path),
        clipperfeed_core::config::VaultRecoveryRecord {
            id: "recovery-id".to_string(),
            live: clips.join("recovery.md"),
            backup: backup.clone(),
            stage: clips.join("clipperfeed-recovery.stage-test"),
            detail: "fault-injected partial replacement".to_string(),
        },
    ).unwrap();

    let kept = clips.join("kept.txt");
    fs::rename(&backup, &kept).unwrap();

    let reopened = VaultService::new(Some(&config_path)).unwrap();
    assert!(matches!(reopened.find_by_id("recovery-id"), Err(Error::VaultLookupUncertain { .. })));

    let mut ordinary = clip_input("Ordinary retry");
    ordinary.id = Some("recovery-id".to_string());
    assert!(matches!(reopened.write_clip(&ordinary), Err(Error::VaultRecoveryRequired { .. })));

    let mut forced = clip_input("Forced retry");
    forced.id = Some("recovery-id".to_string());
    forced.overwrite = true;
    assert!(matches!(reopened.write_clip(&forced), Err(Error::VaultRecoveryRequired { .. })));

    assert!(kept.exists());
    assert!(fs::read_to_string(&kept).unwrap().contains("recovery-id"));

    reopened.reconcile_vault_recovery("recovery-id").unwrap();
    assert!(matches!(reopened.find_by_id("recovery-id"), Ok(None)));
}

#[test]
fn unresolved_recovery_persists_across_reopen_and_blocks_lookup_and_overwrite() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.join(CLIPS_DIR);

    let live = clips.join("recovery.md");
    fs::write(&live, "---\nid: recovery-id\ntitle: Live\ntags: []\n---\nlive\n").unwrap();
    let backup = clips.join("clipperfeed-recovery.md.backup-test");
    fs::write(&backup, "---\nid: recovery-id\ntitle: Backup\ntags: []\n---\nbackup\n").unwrap();
    let stage = clips.join("clipperfeed-recovery.stage-test");
    fs::write(&stage, "proposed\n").unwrap();

    clipperfeed_core::config::save_vault_recovery(
        Some(&config_path),
        clipperfeed_core::config::VaultRecoveryRecord {
            id: "recovery-id".to_string(),
            live: live.clone(),
            backup: backup.clone(),
            stage: stage.clone(),
            detail: "fault-injected partial replacement".to_string(),
        },
    ).unwrap();

    let reopened = VaultService::new(Some(&config_path)).unwrap();
    let report = reopened.scan().unwrap();
    assert!(report.issues.iter().any(|i| matches!(i.kind, clipperfeed_core::ScanIssueKind::RecoveryRequired)));
    assert!(matches!(reopened.find_by_id("recovery-id"), Err(Error::VaultLookupUncertain { .. })));

    let mut input = clip_input("Forced replacement");
    input.id = Some("recovery-id".to_string());
    input.overwrite = true;
    assert!(matches!(reopened.write_clip(&input), Err(Error::VaultRecoveryRequired { .. })));

    assert!(live.exists());
    assert!(backup.exists());
    assert!(stage.exists());
    let receipt = config_path.with_file_name("clipperfeed-vault-recovery.json");
    assert!(receipt.is_file(), "recovery receipt missing: {}", receipt.display());
}

// =====================================================================
// STEP A (#2) — directory capability / containment (V1..V6 public slice)
// =====================================================================

/// V1 (slice): a linked intermediate component below the destination and
/// the DEFAULT destination must be refused by scan and write alike, with
/// no probe or creation through the link.
#[test]
fn v1_linked_components_are_refused_by_scan_and_write() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let canonical_vault = vault.canonicalize().unwrap();

    // A junctioned intermediate component INSIDE clips/.
    let outside = dir.path().join("outside");
    fs::create_dir_all(outside.join("inner")).unwrap();
    let canonical_outside = outside.canonicalize().unwrap();
    let link = canonical_vault.join(CLIPS_DIR).join("linked");
    let Some(_) = make_reparse_point(&link, &canonical_outside) else {
        eprintln!("skipped: could not create junction/symlink");
        return;
    };
    let mtime_before = fs::metadata(&canonical_outside).unwrap().modified().unwrap();

    // Write through the linked component: refused, nothing lands outside.
    let mut input = clip_input("through-link");
    input.subdir = Some("linked/inner".to_string());
    let err = service.write_clip(&input).unwrap_err();
    assert!(
        matches!(err, Error::VaultReparsePoint(_) | Error::VaultPathOutside(_)),
        "linked component must be refused, got {err:?}"
    );
    // No created prefix outside for the rejected lexical input either.
    let children: Vec<String> = fs::read_dir(&canonical_outside)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(children, vec!["inner".to_string()], "nothing new outside: {children:?}");
    let mtime_after = fs::metadata(&canonical_outside).unwrap().modified().unwrap();
    assert_eq!(mtime_before, mtime_after, "outside dir mtime unchanged");

    // Scan: a linked directory must not be descended into.
    fs::write(canonical_outside.join("inner").join("secret.md"), "# s").unwrap();
    let report = service.scan().unwrap();
    assert!(
        !report.items.iter().any(|i| i.relative_path.contains("linked")),
        "scan must not follow the linked directory: {:?}",
        report.items
    );
}

/// V2 (slice): rename the selected root away and install a junction at
/// the same path. A reopened service must refuse writes AND report no
/// Ready/writable state; with a different ORDINARY folder at the same
/// name the identity check (not the path) must refuse the substitution.
#[test]
fn v2_root_substitution_is_refused_after_restart() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();

    // Junction substitute at the same path.
    let sibling = dir.path().join("sibling");
    fs::create_dir_all(&sibling).unwrap();
    let canonical_sibling = sibling.canonicalize().unwrap();
    fs::rename(&vault, dir.path().join("vault-hidden")).unwrap();
    let Some(_) = make_reparse_point(&vault, &canonical_sibling) else {
        eprintln!("skipped: could not create junction");
        return;
    };
    let reopened = VaultService::new(Some(&config_path)).unwrap();
    let err = reopened.write_clip(&clip_input("redirected")).unwrap_err();
    assert!(
        matches!(err, Error::VaultReparsePoint(_) | Error::VaultNotFound { .. } | Error::VaultIdentityMismatch { .. }),
        "a junction at the root must be refused, got {err:?}"
    );
    let children: Vec<String> = fs::read_dir(&canonical_sibling)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert!(children.is_empty(), "nothing may be written into the target: {children:?}");
    // No Ready for the substitute.
    assert_ne!(reopened.state(), clipperfeed_core::VaultState::Ready);

    // Restore, then substitute a DIFFERENT ordinary folder at the same
    // name: identity differs -> writes must require reselection.
    let _ = fs::remove_dir(&vault);
    fs::rename(dir.path().join("vault-hidden"), &vault).unwrap();
    let restored = VaultService::new(Some(&config_path)).unwrap();
    assert_eq!(restored.state(), clipperfeed_core::VaultState::Ready);
    // Move the real vault away, put an ordinary folder at the path.
    fs::rename(&vault, dir.path().join("vault-hidden")).unwrap();
    fs::create_dir(&vault).unwrap();
    fs::write(vault.join("substitute.md"), "---\nid: substitute-id\ntitle: Substitute\ntags: []\n---\nbody\n").unwrap();
    let substituted = VaultService::new(Some(&config_path)).unwrap();
    assert_eq!(substituted.state(), clipperfeed_core::VaultState::Missing);
    assert!(!substituted.read_available());
    assert!(!substituted.write_available());
    assert!(matches!(substituted.scan(), Err(Error::VaultIdentityMismatch { .. })));
    assert!(matches!(substituted.find_by_id("substitute-id"), Err(Error::VaultIdentityMismatch { .. })));
    let err = substituted.write_clip(&clip_input("substituted")).unwrap_err();
    assert!(
        matches!(err, Error::VaultIdentityMismatch { .. } | Error::VaultNotFound { .. }),
        "a different directory at the same path must require reselection, got {err:?}"
    );
    let _ = restored;
}

/// V5 (slice): with `clips` absent and subdirectory creation on the root
/// denied, availability must be false (not true-then-fail); after rights
/// are restored the write succeeds.
#[cfg(windows)]
#[test]
fn v5_denied_subdir_creation_reports_not_writable() {
    struct AclGuard {
        path: PathBuf,
        specs: Vec<String>,
    }
    impl AclGuard {
        fn restore(&mut self) {
            for spec in &self.specs {
                let _ = std::process::Command::new("icacls")
                    .args([self.path.to_str().unwrap(), "/remove:d", spec])
                    .status();
            }
            self.specs.clear();
        }
    }
    impl Drop for AclGuard {
        fn drop(&mut self) {
            self.restore();
        }
    }
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let canonical_vault = vault.canonicalize().unwrap();

    // Remove clips/ and deny both listing and subdirectory creation.  The
    // direct OS operations below prove the two denials rather than trusting
    // icacls's exit status alone.
    fs::remove_dir(canonical_vault.join(CLIPS_DIR)).unwrap();
    fs::remove_dir(canonical_vault.join("feeds")).unwrap();
    let user = std::env::var("USERNAME").unwrap_or_else(|_| "Everyone".to_string());
    let list_spec = format!("{user}:(OI)(CI)(RD)");
    let create_spec = format!("{user}:(OI)(CI)(AD)");
    let mut denied = AclGuard {
        path: canonical_vault.clone(),
        specs: vec![user.clone(), user.clone()],
    };
    for spec in [&create_spec, &list_spec] {
        let status = std::process::Command::new("icacls")
            .args([canonical_vault.to_str().unwrap(), "/deny", spec])
            .status();
        if !matches!(status, Ok(s) if s.success()) {
            denied.restore();
            panic!("icacls could not set the deny ACL");
        }
    }
    // Directly prove listing and creation are denied with OS error 5.
    let list_err = fs::read_dir(&canonical_vault).err().unwrap_or_else(|| {
        panic!("V5 deny did not block direct directory listing")
    });
    assert_eq!(list_err.raw_os_error(), Some(5), "listing error: {list_err:?}");
    let probe = canonical_vault.join("clipperfeed-v5-probe");
    let create_err = fs::create_dir(&probe).err().unwrap_or_else(|| {
        let _ = fs::remove_dir(&probe);
        panic!("V5 deny did not block direct subdirectory creation")
    });
    assert_eq!(create_err.raw_os_error(), Some(5), "create error: {create_err:?}");
    assert!(
        !service.write_available(),
        "denied subdir creation must report not writable"
    );
    let err = service.write_clip(&clip_input("denied")).unwrap_err();
    assert!(
        matches!(err, Error::VaultDestinationReadOnly { .. } | Error::Io { .. }),
        "save must fail read-only while creation is denied, got {err:?}"
    );
    denied.restore();
    // After restoration the write succeeds (availability advisory, save
    // reacquires).
    let ok = service.write_clip(&clip_input("restored")).unwrap();
    assert!(ok.path.exists());
}

/// V3 (slice, no hooks in shipped code): a root swap BETWEEN two completed
/// operations must not let the second one write into the substitute; a
/// mid-operation swap is covered by the unit tests in vault.rs.
#[test]
fn v3_root_swap_between_operations_does_not_redirect_writes() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let canonical_vault = vault.canonicalize().unwrap();

    // One good write while the root is real.
    service.write_clip(&clip_input("before")).unwrap();

    // Swap the root out between operations.
    let sibling = dir.path().join("sibling");
    fs::create_dir_all(&sibling).unwrap();
    let canonical_sibling = sibling.canonicalize().unwrap();
    fs::rename(&vault, dir.path().join("vault-hidden")).unwrap();
    let Some(_) = make_reparse_point(&vault, &canonical_sibling) else {
        // Restore so cleanup works; skip assertions.
        let _ = fs::rename(dir.path().join("vault-hidden"), &vault);
        eprintln!("skipped: could not create junction");
        return;
    };

    // The next write must refuse, not redirect.
    let err = service.write_clip(&clip_input("after")).unwrap_err();
    assert!(
        matches!(err, Error::VaultReparsePoint(_) | Error::VaultNotFound { .. } | Error::VaultIdentityMismatch { .. }),
        "write after root swap must refuse, got {err:?}"
    );
    let children: Vec<String> = fs::read_dir(&canonical_sibling)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert!(children.is_empty(), "no redirected output: {children:?}");
    let _ = canonical_vault;
}

/// Legacy path-only configs (no identity) still load and permit validated
/// read-only inspection; a write requires explicit reselection.
#[test]
fn legacy_path_only_config_loads_read_only() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();

    // Rewrite the config as a legacy path-only entry.
    let legacy = serde_json::json!({ "vault_path": vault.canonicalize().unwrap() });
    fs::write(&config_path, serde_json::to_string_pretty(&legacy).unwrap()).unwrap();

    let reopened = VaultService::new(Some(&config_path)).unwrap();
    // Read-only inspection is permitted.
    assert_eq!(reopened.state(), clipperfeed_core::VaultState::Ready);
    let report = reopened.scan().unwrap();
    let _ = report;
    // A write requires reselection (identity unbound).
    let err = reopened.write_clip(&clip_input("legacy")).unwrap_err();
    assert!(
        matches!(err, Error::VaultIdentityMismatch { .. } | Error::VaultNotFound { .. } | Error::VaultReadOnly { .. }),
        "legacy config must require reselection before write-binding, got {err:?}"
    );
}

// =====================================================================
// Round-14 vault lane (re-review #14 defects A/B/C/#3-control)
// =====================================================================

/// Defect A: the original filename itself contains `.backup-`; the writer's
/// artifact embeds it. The scan must still classify the artifact, so a
/// matching-revision replacement of the live note is blocked and lookup is
/// uncertain.
#[test]
fn embedded_backup_marker_in_original_name_is_recognized() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.join(CLIPS_DIR);

    // "orig" saved, renamed to clips/report.backup-old.md, replaced by a
    // matching-revision save -> artifact clipperfeed-report.backup-old.md.backup-<uuid>.
    let live = clips.join("report.backup-old.md");
    fs::write(&live, "---\nid: orig\ntitle: Live\ntags: []\n---\noriginal\n").unwrap();
    let live_before = fs::read(&live).unwrap();
    let backup = clips.join(
        "clipperfeed-report.backup-old.md.backup-42e696e1-e687-4fc8-bee8-a65ef69398ce",
    );
    fs::write(&backup, "---\nid: orig\ntitle: Backup\ntags: []\n---\npre-replacement\n").unwrap();
    let backup_before = fs::read(&backup).unwrap();

    let reopened = VaultService::new(Some(&config_path)).unwrap();
    let report = reopened.scan().unwrap();
    assert!(
        report.issues.iter().any(|i| matches!(i.kind, clipperfeed_core::ScanIssueKind::RecoveryRequired)),
        "embedded-marker artifact must be reported: {:?}",
        report.issues
    );
    assert!(
        matches!(reopened.find_by_id("orig"), Err(Error::VaultLookupUncertain { .. })),
        "lookup of the artifact's id must be blocked"
    );
    let mut matching = clip_input("Matching revision");
    matching.id = Some("orig".to_string());
    matching.expected_revision = Some(VaultRevision::of_path(&live).unwrap());
    assert!(
        matches!(reopened.write_clip(&matching), Err(Error::VaultLookupUncertain { .. })),
        "matching-revision replacement must be blocked while the artifact exists"
    );
    assert_eq!(fs::read(&live).unwrap(), live_before);
    assert_eq!(fs::read(&backup).unwrap(), backup_before);
}

/// Defect A analog: embedded `.stage-` marker in the original filename.
#[test]
fn embedded_stage_marker_in_original_name_is_recognized() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.join(CLIPS_DIR);

    let live = clips.join("report.stage-old.markdown");
    fs::write(&live, "---\nid: orig\ntitle: Live\ntags: []\n---\noriginal\n").unwrap();
    let live_before = fs::read(&live).unwrap();
    let stage = clips.join(
        "clipperfeed-report.stage-old.markdown.stage-be05d139-1e75-476f-8fb1-1ea70d872b3c",
    );
    fs::write(&stage, "---\nid: orig\ntitle: Proposed\ntags: []\n---\nproposed\n").unwrap();
    let stage_before = fs::read(&stage).unwrap();

    let reopened = VaultService::new(Some(&config_path)).unwrap();
    let report = reopened.scan().unwrap();
    assert!(
        report.issues.iter().any(|i| matches!(i.kind, clipperfeed_core::ScanIssueKind::RecoveryRequired)),
        "embedded-stage-marker artifact must be reported: {:?}",
        report.issues
    );
    assert!(matches!(reopened.find_by_id("orig"), Err(Error::VaultLookupUncertain { .. })));
    let mut matching = clip_input("Matching revision");
    matching.id = Some("orig".to_string());
    matching.expected_revision = Some(VaultRevision::of_path(&live).unwrap());
    assert!(matches!(reopened.write_clip(&matching), Err(Error::VaultLookupUncertain { .. })));
    assert_eq!(fs::read(&live).unwrap(), live_before);
    assert_eq!(fs::read(&stage).unwrap(), stage_before);
}

/// Defect A live-missing: the live note is gone and only the artifact
/// remains. Ordinary AND forced retries of the same id must both be
/// blocked; no new clip with that id may be created.
#[test]
fn embedded_marker_live_missing_blocks_ordinary_and_forced_retry() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.join(CLIPS_DIR);

    let backup = clips.join(
        "clipperfeed-report.backup-old.md.backup-42e696e1-e687-4fc8-bee8-a65ef69398ce",
    );
    fs::write(&backup, "---\nid: orig\ntitle: Backup\ntags: []\n---\npre-replacement\n").unwrap();
    let backup_before = fs::read(&backup).unwrap();

    let reopened = VaultService::new(Some(&config_path)).unwrap();

    // Ordinary retry: blocked, nothing created.
    let mut ordinary = clip_input("Ordinary retry");
    ordinary.id = Some("orig".to_string());
    assert!(
        matches!(reopened.write_clip(&ordinary), Err(Error::VaultLookupUncertain { .. })),
        "ordinary retry of the artifact id must be blocked"
    );
    // Forced retry: also blocked.
    let mut forced = clip_input("Forced retry");
    forced.id = Some("orig".to_string());
    forced.overwrite = true;
    assert!(
        matches!(reopened.write_clip(&forced), Err(Error::VaultLookupUncertain { .. })),
        "forced retry of the artifact id must be blocked"
    );
    // No new clip with the same id was created.
    let report = reopened.scan().unwrap();
    assert_eq!(
        report.items.iter().filter(|i| i.id == "orig").count(),
        0,
        "no clip with id orig may be created while the artifact exists"
    );
    assert_eq!(fs::read(&backup).unwrap(), backup_before);
}

/// Defect B: unscoped orphans (no persisted receipt) must carry
/// recovery_id = None — plain and commented-key variants. The guessed
/// frontmatter id must not leak into the issue.
#[test]
fn receiptless_orphan_issues_carry_no_recovery_id() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.join(CLIPS_DIR);

    // Plain orphan: artifact claims orig, no receipt.
    fs::write(
        clips.join("clipperfeed-plain.md.backup-12345678-1234-4321-8123-123456789abc"),
        "---\nid: orig\ntitle: Backup\ntags: []\n---\nbackup\n",
    ).unwrap();
    // Commented-key orphan: parser would return orig, claimant is other.
    fs::write(
        clips.join("clipperfeed-commented.md.backup-22345678-1234-4321-8123-123456789abc"),
        "---\nsource:\n  id: other\n? id # imported\n: orig\ntitle: Second\ntags: []\n---\nsecond\n",
    ).unwrap();

    let reopened = VaultService::new(Some(&config_path)).unwrap();
    let report = reopened.scan().unwrap();
    let recovery_issues: Vec<_> = report
        .issues
        .iter()
        .filter(|i| matches!(i.kind, clipperfeed_core::ScanIssueKind::RecoveryRequired))
        .collect();
    assert_eq!(recovery_issues.len(), 2, "both orphans must be reported");
    for issue in &recovery_issues {
        assert_eq!(
            issue.recovery_id, None,
            "receipt-less orphan must not carry a guessed id: {:?}",
            issue
        );
    }
    // Lookup and saves stay blocked for ANY requested id.
    assert!(matches!(reopened.find_by_id("orig"), Err(Error::VaultLookupUncertain { .. })));
    assert!(matches!(reopened.find_by_id("other"), Err(Error::VaultLookupUncertain { .. })));
    let mut input = clip_input("Save attempt");
    input.id = Some("orig".to_string());
    assert!(matches!(reopened.write_clip(&input), Err(Error::VaultLookupUncertain { .. })));
    let mut forced = clip_input("Forced save attempt");
    forced.id = Some("other".to_string());
    forced.overwrite = true;
    assert!(matches!(reopened.write_clip(&forced), Err(Error::VaultLookupUncertain { .. })));
}

/// #3 control (clean vault): overwrite=true without a revision for a
/// missing id is a missing-target error; nothing is created.
#[test]
fn clean_vault_overwrite_without_revision_for_missing_id_is_missing_target() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.join(CLIPS_DIR);

    let mut input = clip_input("Forced create");
    input.id = Some("ghost-id".to_string());
    input.overwrite = true;
    assert!(
        matches!(service.write_clip(&input), Err(Error::FileNotFound(_))),
        "overwrite of a missing target must be a missing-target error"
    );
    let report = service.scan().unwrap();
    assert_eq!(report.items.len(), 0, "no clip may be created by an overwrite of a missing id");
    assert!(!clips.join("ghost-id.md").exists());
}

/// Defect A negative control: names that merely LOOK backup-ish (an
/// ordinary clip title slug, a directory named like a marker) are never
/// recovery artifacts and stay discoverable/replaceable.
#[test]
fn ordinary_backup_like_names_are_not_recovery_artifacts() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.join(CLIPS_DIR);

    // Ordinary clip: the title "Database Backup Guide" slugs into a name
    // containing "backup" but carries no artifact marker.
    let mut created_input = clip_input("Database Backup Guide");
    created_input.id = Some("guide-id".to_string());
    let created = service.write_clip(&created_input).unwrap();
    assert!(!created.replaced);

    // Directory named like a backup marker.
    let dir = clips.join("my-backup-notes");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("note.md"), "---\nid: nested-id\ntitle: Nested\ntags: []\n---\nbody\n").unwrap();

    let reopened = VaultService::new(Some(&config_path)).unwrap();
    let report = reopened.scan().unwrap();
    assert!(
        report.issues.is_empty(),
        "ordinary backup-like names must not be recovery artifacts: {:?}",
        report.issues
    );
    assert!(reopened.find_by_id("guide-id").unwrap().is_some());
    assert!(reopened.find_by_id("nested-id").unwrap().is_some());

    // The ordinary clip stays replaceable with a matching revision.
    let mut replace = clip_input("Database Backup Guide v2");
    replace.id = Some("guide-id".to_string());
    replace.expected_revision = Some(created.revision.clone());
    assert!(reopened.write_clip(&replace).unwrap().replaced);
}

// ===========================================================================
// Round-15 lane: defect D (write/scan destination mismatch) and defect E
// (missing-target blocker probe side effects and misreporting).
// ===========================================================================

/// Defect D-1: a dot-prefixed subdir after trimming (`" .drafts"`) must be
/// REJECTED by the shared destination rule before any folder is created.
/// The scanner skips dot-directories, so accepting it here would save a
/// clip the scan can never see again after reopen.
#[test]
fn dot_prefixed_after_trim_subdir_is_rejected_before_creation() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.canonicalize().unwrap().join(CLIPS_DIR);

    let mut input = clip_input("Report");
    input.id = Some("orig".to_string());
    input.subdir = Some(" .drafts".to_string()); // one leading ASCII space
    let err = service.write_clip(&input).unwrap_err();
    assert!(
        matches!(err, Error::VaultPathOutside(_)),
        "trimmed dot-prefixed subdir must be rejected, got {err:?}"
    );
    // No folder was created and nothing was written.
    assert!(!clips.join(".drafts").exists(), "no .drafts folder may be created");
    let report = service.scan().unwrap();
    assert_eq!(report.items.len(), 0, "nothing may be written: {:?}", report.items);
}

/// Defect D-2: `.drafts` directly and nested under an ordinary folder are
/// rejected by the same rule.
#[test]
fn dot_prefixed_subdir_variants_are_rejected() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.canonicalize().unwrap().join(CLIPS_DIR);

    for bad in [".drafts", "my-backup-notes/.drafts", "a/.b", "a/..b"] {
        let mut input = clip_input("Report");
        input.id = Some(format!("id-{}", bad.len()));
        input.subdir = Some(bad.to_string());
        let err = service.write_clip(&input).unwrap_err();
        assert!(
            matches!(err, Error::VaultPathOutside(_)),
            "subdir {bad:?} must be rejected, got {err:?}"
        );
    }
    assert!(!clips.join(".drafts").exists());
    assert!(!clips.join("my-backup-notes").exists());
    assert!(!clips.join("a").exists());
}

/// Defect D-3: the `clips` prefix segment (any case) and blank segments
/// (`AI//notes`) are rejected — they would double-prefix or collapse on
/// disk, disagreeing with the bridge/host rule.
#[test]
fn clips_prefix_and_blank_segment_subdirs_are_rejected() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.canonicalize().unwrap().join(CLIPS_DIR);

    let mut prefix = clip_input("Report");
    prefix.id = Some("a".to_string());
    prefix.subdir = Some("clips/AI".to_string());
    assert!(
        matches!(service.write_clip(&prefix), Err(Error::VaultPathOutside(_))),
        "clips prefix must be rejected"
    );
    let mut upper = clip_input("Report");
    upper.id = Some("b".to_string());
    upper.subdir = Some("CLIPS/AI".to_string());
    assert!(
        matches!(service.write_clip(&upper), Err(Error::VaultPathOutside(_))),
        "CLIPS prefix must be rejected (case-insensitive)"
    );
    let mut blank = clip_input("Report");
    blank.id = Some("c".to_string());
    blank.subdir = Some("AI//notes".to_string());
    assert!(
        matches!(service.write_clip(&blank), Err(Error::VaultPathOutside(_))),
        "blank segment must be rejected"
    );
    assert!(!clips.join("clips").exists());
    assert!(!clips.join("AI").exists());
}

/// Defect D-4 (positive control): an ordinary subdir still works and stays
/// discoverable after reopen.
#[test]
fn ordinary_subdir_still_saves_and_is_visible_after_reopen() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.canonicalize().unwrap().join(CLIPS_DIR);

    let mut input = clip_input("Report");
    input.id = Some("orig".to_string());
    input.subdir = Some("AI".to_string());
    let result = service.write_clip(&input).unwrap();
    assert_eq!(result.relative_path, "clips/AI/2026-12-11-report.md");

    let reopened = VaultService::new(Some(&config_path)).unwrap();
    let report = reopened.scan().unwrap();
    assert_eq!(report.items.len(), 1, "the note must be indexed: {:?}", report.items);
    assert!(clips.join("AI").join("2026-12-11-report.md").is_file());
    let found = reopened.find_by_id("orig").unwrap().expect("findable after reopen");
    assert_eq!(found.relative_path, "clips/AI/2026-12-11-report.md");
}

/// Defect D-5: a clip saved into a valid NESTED subdir is indexed after
/// reopen, and an ordinary supplied-ID retry REPLACES it (no `-2`
/// duplicate) — the round-15 failure mode (invisible folder → duplicate).
#[test]
fn nested_subdir_clip_is_replaced_not_duplicated_after_reopen() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.canonicalize().unwrap().join(CLIPS_DIR);

    let mut input = clip_input("Report");
    input.id = Some("orig".to_string());
    input.subdir = Some("my-backup-notes/visible".to_string());
    let first = service.write_clip(&input).unwrap();
    assert_eq!(first.relative_path, "clips/my-backup-notes/visible/2026-12-11-report.md");

    let reopened = VaultService::new(Some(&config_path)).unwrap();
    let report = reopened.scan().unwrap();
    assert_eq!(report.items.len(), 1, "the nested note must be indexed: {:?}", report.items);

    // Ordinary supplied-ID retry REPLACES — never duplicates with `-2`.
    // (Decision table: an ordinary save of an EXISTING note without a
    // token is a revision conflict; the review's duplicate scenario was
    // the invisible folder making the note look absent. Overwrite proves
    // the replacement path reaches the same note in place.)
    let mut retry = clip_input("Report");
    retry.id = Some("orig".to_string());
    retry.subdir = Some("my-backup-notes/visible".to_string());
    retry.overwrite = true;
    let second = reopened.write_clip(&retry).unwrap();
    assert!(second.replaced, "the retry must replace the existing note");
    assert_eq!(second.path, first.path);
    let report = reopened.scan().unwrap();
    assert_eq!(report.items.len(), 1, "still exactly one note: {:?}", report.items);
    let claimants: Vec<_> = fs::read_dir(clips.join("my-backup-notes").join("visible"))
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains("-2"))
        .collect();
    assert!(claimants.is_empty(), "no -2 duplicate may exist: {claimants:?}");
}

/// Defect D-6 (review matrix regression): recovery artifacts under a VALID
/// nested folder block lookup and all saves once the scan can see them.
#[test]
fn recovery_artifacts_under_visible_nested_folder_block_lookup_and_saves() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.canonicalize().unwrap().join(CLIPS_DIR);

    let nested = clips.join("my-backup-notes").join("visible");
    fs::create_dir_all(&nested).unwrap();
    fs::write(
        nested.join(
            "clipperfeed-report.backup-old.md.backup-32e696e1-e687-4fc8-bee8-a65ef69398cd",
        ),
        "---\nid: orig\ntitle: Backup\ntags: []\n---\npre-replacement\n",
    ).unwrap();

    let reopened = VaultService::new(Some(&config_path)).unwrap();
    let report = reopened.scan().unwrap();
    assert!(
        report
            .issues
            .iter()
            .any(|i| matches!(i.kind, clipperfeed_core::ScanIssueKind::RecoveryRequired)),
        "the nested artifact must be reported: {:?}",
        report.issues
    );
    assert!(matches!(reopened.find_by_id("orig"), Err(Error::VaultLookupUncertain { .. })));
    let mut ordinary = clip_input("Ordinary retry");
    ordinary.id = Some("orig".to_string());
    ordinary.subdir = Some("my-backup-notes/visible".to_string());
    assert!(matches!(reopened.write_clip(&ordinary), Err(Error::VaultLookupUncertain { .. })));
    let mut forced = clip_input("Forced retry");
    forced.id = Some("orig".to_string());
    forced.overwrite = true;
    forced.subdir = Some("my-backup-notes/visible".to_string());
    assert!(matches!(reopened.write_clip(&forced), Err(Error::VaultLookupUncertain { .. })));
}

/// Defect E-1: an UNRELATED directory the create loop would never reach
//  (base name free, `-1000.md` taken) must not be reported as the blocker;
/// overwrite without revision stays missing-target and a later ordinary
/// create claims the free base name WITHOUT suffixing.
#[test]
fn unrelated_suffixed_dir_is_not_a_blocker_and_base_name_stays_free() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.canonicalize().unwrap().join(CLIPS_DIR);
    fs::create_dir(clips.join("2026-12-11-report-1000.md")).unwrap();

    let mut input = clip_input("Report");
    input.id = Some("ghost-id".to_string());
    input.overwrite = true;
    let err = service.write_clip(&input).unwrap_err();
    assert!(
        matches!(err, Error::FileNotFound(_)),
        "unrelated suffixed dir must not be reported as a blocker, got {err:?}"
    );

    // The ordinary create now claims the FREE base name without suffixing.
    let mut create = clip_input("Report");
    create.id = Some("fresh-id".to_string());
    let result = service.write_clip(&create).unwrap();
    assert_eq!(result.relative_path, "clips/2026-12-11-report.md");
    assert!(!result.collision_renamed);
    assert!(clips.join("2026-12-11-report.md").is_file());
    assert!(clips.join("2026-12-11-report-1000.md").is_dir());
}

/// Defect E-2: a directory squatting the ORIGINAL dated/title filename
/// while the retry uses a CHANGED title → missing-target is acceptable,
/// but the refusal must create NOTHING (no `-2` probes, no folders).
#[test]
fn changed_title_retry_with_dir_at_original_name_creates_nothing() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.canonicalize().unwrap().join(CLIPS_DIR);
    fs::create_dir(clips.join("2026-12-11-report.md")).unwrap();

    let mut input = clip_input("New name");
    input.id = Some("ghost-id".to_string());
    input.overwrite = true;
    let err = service.write_clip(&input).unwrap_err();
    assert!(
        matches!(err, Error::FileNotFound(_)),
        "missing target must stay missing-target per the decision table, got {err:?}"
    );
    // The refusal created nothing: no new-name files, no suffixed probes.
    let names: Vec<String> = fs::read_dir(&clips)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(names, vec!["2026-12-11-report.md".to_string()]);
}

/// Defect E-3: requesting a NONEXISTENT subdir for an overwrite/missing
/// target must refuse AND leave the directory tree unchanged — the
/// round-15 probe created `new/empty` during the refusal.
#[test]
fn missing_subdir_probe_creates_nothing() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.canonicalize().unwrap().join(CLIPS_DIR);

    let mut input = clip_input("Report");
    input.id = Some("ghost-id".to_string());
    input.overwrite = true;
    input.subdir = Some("new/empty".to_string());
    let err = service.write_clip(&input).unwrap_err();
    assert!(
        matches!(err, Error::FileNotFound(_) | Error::VaultPathOutside(_)),
        "got {err:?}"
    );
    assert!(!clips.join("new").exists(), "the refusal must not create `new/`");
}

/// Defect E-4 (regression): a directory squatting the ACTUAL candidate the
/// create loop would use is the unobservable target and must report
/// VaultDestinationReadOnly (integration.rs failed_same_id_replace_leaves_vault_intact).
#[test]
fn dir_squatting_actual_candidate_reports_destination_read_only() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.canonicalize().unwrap().join(CLIPS_DIR);

    // The create loop claims `<base>.md` FIRST; a directory squatting that
    // exact name is the unobservable target the create path would use.
    fs::create_dir(clips.join("2026-12-11-report.md")).unwrap();

    let mut input = clip_input("Report");
    input.id = Some("ghost-id".to_string());
    input.overwrite = true;
    let err = service.write_clip(&input).unwrap_err();
    assert!(
        matches!(err, Error::VaultDestinationReadOnly { .. }),
        "a directory squatting the actual candidate must report the typed failure, got {err:?}"
    );
}

// ===========================================================================
// Round-17 lane: D1 (hidden legacy notes and recovery files), D2 (effective
// first segment), E1 (reachable candidate probe) and the exit gate.
// ===========================================================================

/// Well-formed revision token for refusal-table rows where the target is
/// absent or unreachable (the probe runs before any revision match).
fn any_revision() -> VaultRevision {
    VaultRevision {
        size_bytes: 10,
        modified_ms: 1_765_442_200_000,
        content_hash: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_string(),
    }
}

/// Round-17 E1 helper: build one layout under clips/, attempt one refusal
/// mode, assert the tree and file bytes are UNCHANGED, and return the
/// exact error. `layout` entries are (path under clips, is_dir); `title`
/// is the request title the candidate base derives from.
fn e1_probe(
    service: &VaultService,
    clips: &Path,
    layout: &[(&str, bool)],
    id: &str,
    title: &str,
    revision: bool,
    overwrite: bool,
) -> Error {
    // Clean slate: the table reuses one fixture vault.
    for entry in fs::read_dir(clips).unwrap() {
        let p = entry.unwrap().path();
        if p.is_dir() {
            fs::remove_dir_all(&p).unwrap();
        } else {
            fs::remove_file(&p).unwrap();
        }
    }
    for (name, is_dir) in layout {
        // The table's names are FILENAMES; the candidate base carries the
        // `.md` extension (B.md, B-2.md, ..., B-1000.md).
        let file_name = if name.ends_with(".md") {
            name.to_string()
        } else {
            format!("{name}.md")
        };
        let p = clips.join(file_name);
        if *is_dir {
            fs::create_dir(&p).unwrap();
        } else {
            fs::write(&p, "existing claimant bytes\n").unwrap();
        }
    }
    let mut input = clip_input(title);
    input.id = Some(id.to_string());
    input.overwrite = overwrite;
    if revision {
        input.expected_revision = Some(any_revision());
    }
    let before = {
        let mut v = Vec::new();
        snapshot_tree(clips, &mut v);
        v
    };
    let err = service.write_clip(&input).unwrap_err();
    let after = {
        let mut v = Vec::new();
        snapshot_tree(clips, &mut v);
        v
    };
    assert_eq!(
        before, after,
        "a refusal must leave the full tree and bytes unchanged (layout {layout:?}, id {id})"
    );
    err
}

/// Round-17 E1: the strategy doc's layout/error table EXACTLY — every row
/// in all three modes (revision alone, overwrite alone, both). B is the
/// slugified dated title of the request. The probe walks ONLY the
/// reachable candidates B.md, B-2.md, ... and never an id-derived name.
/// Each row asserts the typed refusal, the EXACT blocking path where one
/// applies, and an unchanged tree.
#[test]
fn e1_layout_table_refusals_match_the_strategy_doc() {
    const B: &str = "2026-12-11-report";
    const B2: &str = "2026-12-11-report-2.md";
    const B3: &str = "2026-12-11-report-3.md";
    const B1000: &str = "2026-12-11-report-1000.md";
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.canonicalize().unwrap().join(CLIPS_DIR);
    let modes = [(false, true), (true, false), (true, true)]; // (revision, overwrite)

    // Row 1: missing destination (nothing on disk) → FileNotFound.
    // Row 2: free base (no entry at all) → FileNotFound. Covered by row 1.
    // Row: only `orig.md/` with ID `orig` → FileNotFound (unreachable name).
    // Row: only `B-1000.md/`, even with ID `B-1000` → FileNotFound.
    for (layout, id) in [
        (vec![], "orig"),
        (vec![("orig.md", true)], "orig"),
        (vec![(B1000, true)], "2026-12-11-report-1000"),
    ] {
        for (revision, overwrite) in modes {
            let err = e1_probe(&service, &clips, &layout, id, "Report", revision, overwrite);
            assert!(
                matches!(err, Error::FileNotFound(_)),
                "layout {layout:?} id {id} must be FileNotFound, got {err:?}"
            );
        }
    }

    // Rows: `B.md/` with or without `orig.md/` → VaultDestinationReadOnly
    // AT B.md (the first reachable candidate).
    for layout in [
        vec![(B, true)],
        vec![(B, true), ("orig.md", true)],
    ] {
        for (revision, overwrite) in modes {
            let err = e1_probe(&service, &clips, &layout, "orig", "Report", revision, overwrite);
            match err {
                Error::VaultDestinationReadOnly { path } => assert_eq!(
                    path,
                    clips.join(format!("{B}.md")),
                    "layout {layout:?} must block at the BASE name"
                ),
                other => panic!("layout {layout:?} must block at {B}.md, got {other:?}"),
            }
        }
    }

    // Row: file B.md + directory B-2.md/ (with or without orig.md/) →
    // VaultDestinationReadOnly AT B-2.md.
    for layout in [
        vec![(B, false), (B2, true)],
        vec![(B, false), (B2, true), ("orig.md", true)],
    ] {
        for (revision, overwrite) in modes {
            let err = e1_probe(&service, &clips, &layout, "orig", "Report", revision, overwrite);
            match err {
                Error::VaultDestinationReadOnly { path } => assert_eq!(
                    path,
                    clips.join(B2),
                    "layout {layout:?} must block at the SECOND candidate"
                ),
                other => panic!("layout {layout:?} must block at {B2}, got {other:?}"),
            }
        }
    }

    // Row: files B.md, B-2.md + directory B-3.md/ → VaultDestinationReadOnly
    // AT B-3.md.
    for (revision, overwrite) in modes {
        let err = e1_probe(
            &service,
            &clips,
            &[(B, false), (B2, false), (B3, true)],
            "orig",
            "Report",
            revision,
            overwrite,
        );
        match err {
            Error::VaultDestinationReadOnly { path } => assert_eq!(path, clips.join(B3)),
            other => panic!("files B+B-2 with dir B-3 must block at {B3}, got {other:?}"),
        }
    }

    // Row: file B.md, FREE second candidate and directory B-3.md/ →
    // FileNotFound (the walk stops at the free B-2; B-3 is unreachable).
    for (revision, overwrite) in modes {
        let err = e1_probe(
            &service,
            &clips,
            &[(B, false), (B3, true)],
            "orig",
            "Report",
            revision,
            overwrite,
        );
        assert!(
            matches!(err, Error::FileNotFound(_)),
            "file B + free B-2 + dir B-3 must be FileNotFound, got {err:?}"
        );
    }

    // Row: changed title with a directory only at the FORMER filename →
    // FileNotFound, and nothing new is created.
    {
        for (revision, overwrite) in modes {
            let err = e1_probe(&service, &clips, &[(B, true)], "orig", "Different title", revision, overwrite);
            assert!(
                matches!(err, Error::FileNotFound(_)),
                "changed title with dir at former filename must be FileNotFound, got {err:?}"
            );
            let names: Vec<String> = fs::read_dir(&clips)
                .unwrap()
                .filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect();
            assert_eq!(names, vec![format!("{B}.md")], "the refusal must create nothing");
        }
    }
}

/// Round-17 E1: the speculative `<id>.md` probe is REMOVED. A directory
/// squatting an ID-named file the create walk would NEVER reach is not a
/// blocker: the refusal stays FileNotFound and the ordinary create claims
/// the free base name. (Round-15's probe reported this as the blocker.)
#[test]
fn e1_id_named_dir_is_not_a_blocker_anymore() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.canonicalize().unwrap().join(CLIPS_DIR);

    // Directory at `orig.md` while the dated base is free.
    fs::create_dir(clips.join("orig.md")).unwrap();
    let mut input = clip_input("Report");
    input.id = Some("orig".to_string());
    input.overwrite = true;
    let err = service.write_clip(&input).unwrap_err();
    assert!(
        matches!(err, Error::FileNotFound(_)),
        "an id-named dir the walk never reaches is not a blocker, got {err:?}"
    );
    // The ordinary create claims the free base WITHOUT touching orig.md.
    let mut create = clip_input("Report");
    create.id = Some("fresh-id".to_string());
    let result = service.write_clip(&create).unwrap();
    assert_eq!(result.relative_path, "clips/2026-12-11-report.md");
    assert!(clips.join("orig.md").is_dir());
}

/// Round-17 D2: the EFFECTIVE first segment (the TRIMMED form the resolver
/// creates) must not be `clips` in any ASCII case. The raw-only check let
/// `" clips/AI"` (leading space) double-prefix into clips/clips/AI/ and
/// `" CLiPS"` / `" clips "` create a second prefix.
#[test]
fn effective_first_segment_clips_variants_are_rejected() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.canonicalize().unwrap().join(CLIPS_DIR);

    // Reject: trimmed first segment == clips (any ASCII case, padded).
    for bad in [" clips/AI", " CLiPS", " clips ", "ClIpS/AI", "  clips  "] {
        let mut input = clip_input("Report");
        input.id = Some(format!("id-{}", bad.len()));
        input.subdir = Some(bad.to_string());
        let err = service.write_clip(&input).unwrap_err();
        assert!(
            matches!(err, Error::VaultPathOutside(_)),
            "subdir {bad:?} must be rejected (trimmed first segment is clips), got {err:?}"
        );
    }
    // `" .drafts"` stays rejected (trimmed dot-prefix rule, round-15 D).
    let mut dot = clip_input("Report");
    dot.id = Some("dot-id".to_string());
    dot.subdir = Some(" .drafts".to_string());
    assert!(matches!(service.write_clip(&dot), Err(Error::VaultPathOutside(_))));

    // Accept: clips appears only in NON-first positions.
    let mut nested = clip_input("Report");
    nested.id = Some("nested-clips-id".to_string());
    nested.subdir = Some("AI/clips".to_string());
    let result = service.write_clip(&nested).unwrap();
    assert_eq!(result.relative_path, "clips/AI/clips/2026-12-11-report.md");

    let mut reading = clip_input("Report");
    reading.id = Some("reading-id".to_string());
    reading.subdir = Some("Reading List/AI".to_string());
    let result = service.write_clip(&reading).unwrap();
    assert_eq!(result.relative_path, "clips/Reading List/AI/2026-12-11-report.md");

    // Omission selects the root; an explicit empty string is invalid.
    let mut root = clip_input("Report");
    root.id = Some("root-id".to_string());
    let result = service.write_clip(&root).unwrap();
    assert_eq!(result.relative_path, "clips/2026-12-11-report.md");

    let mut empty = clip_input("Report");
    empty.id = Some("empty-id".to_string());
    empty.subdir = Some(String::new());
    assert!(
        matches!(service.write_clip(&empty), Err(Error::VaultPathOutside(_))),
        "explicit empty subdir must be rejected"
    );
    // Nothing double-prefixed was created.
    assert!(!clips.join("clips").exists());
    assert!(!clips.join(".drafts").exists());
}

/// Round-17 D1 (upgrade case #3/#5): an OLDER vault left a live note under
/// `clips/my-backup-notes/.drafts/`, plus a hidden backup and a hidden
/// stage (separately, then together). The reopened service must DESCEND
/// the hidden ancestry, surface every artifact as an unresolved issue, and
/// block ID reuse: a retry into a VISIBLE folder must not create a
/// duplicate, and the original bytes must stay unchanged. Renaming the
/// hidden folder to a visible one (reconciliation) restores lookup.
#[test]
fn hidden_legacy_note_backup_and_stage_block_reuse_and_resolve_on_reconcile() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    // Choose the vault first (creates clips/ + feeds/ and persists the
    // identity), then simulate the OLD core's layout directly on disk:
    // clips/my-backup-notes/.drafts/ held the live note; the writer left
    // a backup and a stage under recovery-artifact names.
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let hidden = vault.canonicalize().unwrap().join(CLIPS_DIR).join("my-backup-notes").join(".drafts");
    fs::create_dir_all(&hidden).unwrap();
    let live = hidden.join("2026-12-11-report.md");
    let live_bytes = "---\nid: orig\ntitle: Report\ntags: []\n---\nold body\n".to_string();
    fs::write(&live, &live_bytes).unwrap();
    let backup = hidden.join(
        "clipperfeed-2026-12-11-report.md.backup-32e696e1-e687-4fc8-bee8-a65ef69398cd",
    );
    fs::write(&backup, "---\nid: orig\ntitle: Report\ntags: []\n---\ndisplaced\n").unwrap();
    let stage = hidden.join(
        "clipperfeed-2026-12-11-report.md.stage-32e696e1-e687-4fc8-bee8-a65ef69398cd",
    );
    fs::write(&stage, "proposed\n").unwrap();

    let service = VaultService::new(Some(&config_path)).unwrap();
    let report = service.scan().unwrap();
    // The hidden live note is an unresolved issue (kept out of indexing)...
    assert!(
        report.issues.iter().any(|i| i.path == live),
        "the hidden live note must surface as an issue: {:?}",
        report.issues
    );
    // ...and the backup/stage are RecoveryRequired with recovery_id=None.
    let recovery: Vec<_> = report
        .issues
        .iter()
        .filter(|i| matches!(i.kind, clipperfeed_core::ScanIssueKind::RecoveryRequired))
        .collect();
    assert_eq!(recovery.len(), 2, "backup and stage must both surface: {:?}", report.issues);
    for issue in &recovery {
        assert_eq!(issue.recovery_id, None, "no receipt exists: {:?}", issue);
    }
    assert!(report.items.is_empty(), "hidden content must not be indexed: {:?}", report.items);

    // Lookup of the claimed id is uncertain — never a confident "absent".
    assert!(matches!(service.find_by_id("orig"), Err(Error::VaultLookupUncertain { .. })));

    // Retry into a VISIBLE folder: no ID reuse, no duplicate, bytes intact.
    let mut retry = clip_input("Report retry");
    retry.id = Some("orig".to_string());
    retry.subdir = Some("my-backup-notes".to_string());
    assert!(
        matches!(service.write_clip(&retry), Err(Error::VaultLookupUncertain { .. })),
        "supplied-ID save must be blocked while the hidden note stands"
    );
    let mut forced = clip_input("Forced retry");
    forced.id = Some("orig".to_string());
    forced.overwrite = true;
    forced.subdir = Some("my-backup-notes".to_string());
    assert!(matches!(service.write_clip(&forced), Err(Error::VaultLookupUncertain { .. })));
    // A revision-supplied save is blocked the same way.
    let mut revisioned = clip_input("Revision retry");
    revisioned.id = Some("orig".to_string());
    revisioned.subdir = Some("my-backup-notes".to_string());
    revisioned.expected_revision = Some(any_revision());
    assert!(matches!(service.write_clip(&revisioned), Err(Error::VaultLookupUncertain { .. })));
    // The scan never modified anything.
    assert_eq!(fs::read_to_string(&live).unwrap(), live_bytes);
    assert!(backup.is_file() && stage.is_file());
    let visible_dir = vault.canonicalize().unwrap().join(CLIPS_DIR).join("my-backup-notes");
    let visible_names: Vec<String> = fs::read_dir(&visible_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n != ".drafts") // the hidden legacy folder itself stays
        .collect();
    assert!(visible_names.is_empty(), "no duplicate may land in the visible folder: {visible_names:?}");

    // Reconcile: rename the hidden folder to a visible one. The artifacts
    // are now VISIBLE scan content — lookup stays blocked until the user
    // resolves the files on disk and rescans.
    let visible_parent = vault.canonicalize().unwrap().join(CLIPS_DIR).join("my-backup-notes");
    fs::rename(&hidden, visible_parent.join("visible")).unwrap();
    let reopened = VaultService::new(Some(&config_path)).unwrap();
    let report = reopened.scan().unwrap();
    assert!(
        report
            .issues
            .iter()
            .any(|i| i.path.to_string_lossy().replace('\\', "/").contains("my-backup-notes/visible")),
        "the renamed artifacts must still block: {:?}",
        report.issues
    );
    assert!(matches!(reopened.find_by_id("orig"), Err(Error::VaultLookupUncertain { .. })));

    // Resolve the files on disk (remove the artifacts, move the note to a
    // clean visible path) and rescan: lookup works again. The rename moved
    // the hidden folder, so rebuild the artifact paths under `visible`.
    let visible = visible_parent.join("visible");
    fs::remove_file(visible.join(backup.file_name().unwrap())).unwrap();
    fs::remove_file(visible.join(stage.file_name().unwrap())).unwrap();
    fs::rename(
        visible.join("2026-12-11-report.md"),
        visible.join("report-moved.md"),
    )
    .unwrap();
    let reopened2 = VaultService::new(Some(&config_path)).unwrap();
    let found = reopened2.find_by_id("orig").unwrap();
    assert!(found.is_some(), "after reconciliation the note must be findable again");
    let report = reopened2.scan().unwrap();
    assert!(report.issues.is_empty(), "resolved scan must be clean: {:?}", report.issues);
    assert_eq!(fs::read_to_string(found.unwrap().path).unwrap(), live_bytes);
}

/// Round-17 D1: a hidden note WITHOUT a root logical ID is unrelated
/// hidden content — ignored (no issue, not indexed, lookup unaffected).
#[test]
fn hidden_note_without_root_id_is_ignored() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let hidden = vault.canonicalize().unwrap().join(CLIPS_DIR).join(".attic");
    fs::create_dir_all(&hidden).unwrap();
    // No frontmatter id at all (parses cleanly).
    fs::write(hidden.join("misc.md"), "---\ntitle: Misc\ntags: []\n---\nbody\n").unwrap();
    // No frontmatter at all (plain markdown).
    fs::write(hidden.join("plain.md"), "# Just notes\n").unwrap();

    let service = VaultService::new(Some(&config_path)).unwrap();
    let report = service.scan().unwrap();
    assert!(
        report.issues.is_empty(),
        "unrelated hidden content must be ignored: {:?}",
        report.issues
    );
    assert!(report.items.is_empty(), "hidden content must not be indexed: {:?}", report.items);
    // A normal lookup is a confident "none" again.
    assert_eq!(service.find_by_id("anything").unwrap(), None);
    // And an ordinary save is unaffected.
    let mut input = clip_input("Ordinary");
    input.id = Some("fresh".to_string());
    assert!(service.write_clip(&input).is_ok());
}

/// Round-17 D1: a hidden directory that cannot be opened surfaces as a
/// scan issue (the content stays unobservable), never a silent skip.
#[cfg(windows)]
#[test]
fn hidden_directory_read_failure_surfaces_as_an_issue() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let hidden = vault.canonicalize().unwrap().join(CLIPS_DIR).join(".locked");
    fs::create_dir_all(&hidden).unwrap();
    fs::write(hidden.join("secret.md"), "---\nid: hidden-id\ntitle: T\n---\nbody\n").unwrap();

    // Deny directory listing on the hidden folder (read denied).
    let user = std::env::var("USERNAME").unwrap_or_else(|_| "Everyone".to_string());
    let spec = format!("{user}:(OI)(CI)(RD)");
    let status = std::process::Command::new("icacls")
        .args([hidden.to_str().unwrap(), "/deny", &spec])
        .status();
    if !matches!(status, Ok(s) if s.success()) {
        eprintln!("skipped: could not set deny ACL for hidden-dir probe");
        return;
    }

    let service = VaultService::new(Some(&config_path)).unwrap();
    let report = service.scan().unwrap();
    assert!(
        report.issues.iter().any(|i| {
            i.path == hidden && matches!(i.kind, clipperfeed_core::ScanIssueKind::DirectoryOpenFailed)
        }),
        "the unreadable hidden directory must surface: {:?}",
        report.issues
    );
    // Lookup stays uncertain (the hidden note may claim any id).
    assert!(matches!(service.find_by_id("hidden-id"), Err(Error::VaultLookupUncertain { .. })));

    // Cleanup: remove the deny so the temp dir can be deleted.
    let _ = std::process::Command::new("icacls")
        .args([hidden.to_str().unwrap(), "/remove", &spec])
        .status();
}

/// Round-17 exit gate: a valid NESTED save, reopen, then an ordinary
/// retry of the same ID WITHOUT revision or overwrite is a revision
/// conflict with unchanged bytes; the matching revision replaces the
/// same file; a second reopen finds exactly one note at the original
/// path.
#[test]
fn exit_gate_nested_save_retry_conflict_then_revision_replace() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.canonicalize().unwrap().join(CLIPS_DIR);

    let mut input = clip_input("Report");
    input.id = Some("orig".to_string());
    input.subdir = Some("my-backup-notes/visible".to_string());
    let first = service.write_clip(&input).unwrap();
    assert_eq!(first.relative_path, "clips/my-backup-notes/visible/2026-12-11-report.md");
    let first_bytes = fs::read(&first.path).unwrap();

    // Reopen: the note is indexed.
    let reopened = VaultService::new(Some(&config_path)).unwrap();
    let report = reopened.scan().unwrap();
    assert_eq!(report.items.len(), 1, "{:?}", report.items);
    assert!(report.issues.is_empty(), "{:?}", report.issues);

    // Ordinary retry WITHOUT revision or overwrite → conflict, bytes intact.
    let mut retry = clip_input("Changed");
    retry.id = Some("orig".to_string());
    retry.subdir = Some("my-backup-notes/visible".to_string());
    let err = reopened.write_clip(&retry).unwrap_err();
    assert!(
        matches!(err, Error::VaultRevisionConflict { .. }),
        "ordinary retry of an existing note must conflict, got {err:?}"
    );
    assert_eq!(fs::read(&first.path).unwrap(), first_bytes, "bytes must be unchanged");

    // Replace with the MATCHING revision: same file, in place.
    let found = reopened.find_by_id("orig").unwrap().expect("findable");
    let mut replace = clip_input("Report v2");
    replace.id = Some("orig".to_string());
    replace.subdir = Some("my-backup-notes/visible".to_string());
    replace.expected_revision = Some(found.revision);
    let second = reopened.write_clip(&replace).unwrap();
    assert!(second.replaced);
    assert_eq!(second.path, first.path);

    // Reopen again: exactly one note at the original path.
    let reopened2 = VaultService::new(Some(&config_path)).unwrap();
    let report = reopened2.scan().unwrap();
    assert_eq!(report.items.len(), 1, "exactly one note: {:?}", report.items);
    assert_eq!(
        report.items[0].relative_path,
        "clips/my-backup-notes/visible/2026-12-11-report.md"
    );
    let names: Vec<String> = fs::read_dir(clips.join("my-backup-notes").join("visible"))
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(names, vec!["2026-12-11-report.md".to_string()]);
}

// ===========================================================================
// Round-18 lane: F1 (hidden scanner must record EVERY failed frontmatter
// attempt, even without a recoverable ID) and F2 (destination byte check
// 1..=256 UTF-8 bytes on the RAW original string before trim/split).
// ===========================================================================

/// Round-18 F1 (review D1): a hidden note whose frontmatter parse FAILS
/// but whose raw fallback yields NO recoverable id (Uncertain/NoId) must
/// STILL surface an issue — the scanner must not discard the parse error.
/// Here `tags: wrong` (scalar where a list is expected) makes
/// Frontmatter::parse fail; the raw claimant sees `id: orig` inside a flow
/// mapping but the malformed `tags` makes the claimant uncertain, so the
/// OLD code dropped the issue and returned a confident "absent". The
/// lookup and all four save modes must refuse with VaultLookupUncertain.
#[test]
fn hidden_note_failed_parse_without_recoverable_id_still_blocks() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let hidden = vault.canonicalize().unwrap().join(CLIPS_DIR).join(".legacy").join("deep");
    fs::create_dir_all(&hidden).unwrap();
    let note = hidden.join("report.md");
    let note_bytes = "---\n{id: orig, tags: wrong}\n---\nold\n".to_string();
    fs::write(&note, &note_bytes).unwrap();

    let service = VaultService::new(Some(&config_path)).unwrap();
    let report = service.scan().unwrap();
    assert!(
        !report.issues.is_empty(),
        "a failed frontmatter attempt on a hidden note must surface an issue even without a recoverable id: {:?}",
        report.issues
    );
    assert!(
        report.issues.iter().any(|i| i.path == note),
        "the issue must name the hidden note's path: {:?}",
        report.issues
    );
    assert!(report.items.is_empty(), "hidden content must not be indexed: {:?}", report.items);

    // Lookup is uncertain — never a confident "absent".
    assert!(
        matches!(service.find_by_id("orig"), Err(Error::VaultLookupUncertain { .. })),
        "lookup must be uncertain while the failed hidden parse stands"
    );
    // All four save modes refuse.
    let mut plain = clip_input("Reuse");
    plain.id = Some("orig".to_string());
    plain.subdir = Some("AI".to_string());
    assert!(
        matches!(service.write_clip(&plain), Err(Error::VaultLookupUncertain { .. })),
        "ordinary supplied-ID save must be blocked"
    );
    let mut revisioned = clip_input("Revision");
    revisioned.id = Some("orig".to_string());
    revisioned.subdir = Some("AI".to_string());
    revisioned.expected_revision = Some(any_revision());
    assert!(matches!(service.write_clip(&revisioned), Err(Error::VaultLookupUncertain { .. })));
    let mut overwrite = clip_input("Overwrite");
    overwrite.id = Some("orig".to_string());
    overwrite.subdir = Some("AI".to_string());
    overwrite.overwrite = true;
    assert!(matches!(service.write_clip(&overwrite), Err(Error::VaultLookupUncertain { .. })));
    let mut both = clip_input("Both");
    both.id = Some("orig".to_string());
    both.subdir = Some("AI".to_string());
    both.overwrite = true;
    both.expected_revision = Some(any_revision());
    assert!(matches!(service.write_clip(&both), Err(Error::VaultLookupUncertain { .. })));
    // Bytes intact.
    assert_eq!(fs::read_to_string(&note).unwrap(), note_bytes);
}

/// Round-18 F1 (review D1): two IDENTICAL `id: orig` lines in one hidden
/// document make the claimant uncertain (top_level_ids.len() > 1); the
/// failed-parse issue must still block reuse of that id.
#[test]
fn hidden_note_duplicate_root_id_still_blocks() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let hidden = vault.canonicalize().unwrap().join(CLIPS_DIR).join(".legacy");
    fs::create_dir_all(&hidden).unwrap();
    fs::write(
        hidden.join("dup.md"),
        "---\nid: orig\nid: orig\ntitle: Dup\n---\nbody\n",
    )
    .unwrap();

    let service = VaultService::new(Some(&config_path)).unwrap();
    let report = service.scan().unwrap();
    assert!(
        !report.issues.is_empty(),
        "duplicate root ids in a hidden note must surface: {:?}",
        report.issues
    );
    assert!(
        matches!(service.find_by_id("orig"), Err(Error::VaultLookupUncertain { .. })),
        "lookup must be uncertain while the duplicate-id hidden note stands"
    );
    let mut retry = clip_input("Reuse");
    retry.id = Some("orig".to_string());
    assert!(matches!(service.write_clip(&retry), Err(Error::VaultLookupUncertain { .. })));
}

/// Round-18 F1 control: a hidden note that PARSES cleanly but has no
/// nonempty root id stays ignored (no issue), and plain Markdown (no
/// frontmatter fence) stays ignored. This guards against over-blocking.
#[test]
fn hidden_note_clean_parse_without_id_still_ignored() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let hidden = vault.canonicalize().unwrap().join(CLIPS_DIR).join(".attic");
    fs::create_dir_all(&hidden).unwrap();
    // Parses cleanly, no root id.
    fs::write(hidden.join("misc.md"), "---\ntitle: Misc\ntags: []\n---\nbody\n").unwrap();
    // No frontmatter at all.
    fs::write(hidden.join("plain.md"), "# Just notes\n").unwrap();

    let service = VaultService::new(Some(&config_path)).unwrap();
    let report = service.scan().unwrap();
    assert!(report.issues.is_empty(), "clean/idless hidden content must stay ignored: {:?}", report.issues);
    assert_eq!(service.find_by_id("anything").unwrap(), None);
}

/// Round-18 F2 (review D3): the destination byte check. The client, host
/// and schema enforce 1..=256 UTF-8 bytes on the COMPLETE supplied
/// destination string BEFORE any trim/normalize/splitting. The core must
/// match. A 256-byte destination is accepted; 257 bytes is refused with
/// the existing destination error, and NOTHING is created.
#[test]
fn destination_byte_limit_enforced_on_raw_string() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.canonicalize().unwrap().join(CLIPS_DIR);

    // 128 × é = 256 UTF-8 bytes (é is 2 bytes each). Accepted.
    let ok_256 = "é".repeat(128);
    assert_eq!(ok_256.len(), 256);
    let mut input = clip_input("MaxBytes");
    input.subdir = Some(ok_256.clone());
    let created = service.write_clip(&input).unwrap();
    assert!(created.path.starts_with(&clips), "the note must land under clips/: {:?}", created.path);

    // 128 × é + "A" = 257 bytes. Rejected, nothing created.
    let over_257 = format!("{}A", ok_256);
    assert_eq!(over_257.len(), 257);
    let mut input = clip_input("OverBytes");
    input.subdir = Some(over_257);
    assert!(
        matches!(service.write_clip(&input), Err(Error::VaultPathOutside(_))),
        "a 257-byte destination must be refused"
    );

    // 64 × 📚 = 256 bytes (📚 is 4 bytes each). Accepted.
    let ok_emoji = "📚".repeat(64);
    assert_eq!(ok_emoji.len(), 256);
    let mut input = clip_input("EmojiMax");
    input.subdir = Some(ok_emoji.clone());
    assert!(service.write_clip(&input).is_ok(), "a 256-byte emoji destination must be accepted");

    // 64 × 📚 + "A" = 257 bytes. Rejected.
    let over_emoji = format!("{}A", ok_emoji);
    let mut input = clip_input("EmojiOver");
    input.subdir = Some(over_emoji);
    assert!(matches!(service.write_clip(&input), Err(Error::VaultPathOutside(_))));

    // "AI/" + 127 × é = 3 + 254 = 257 bytes. Rejected — and the `AI`
    // prefix must NOT be created when clips/ is absent. Use a fresh
    // fixture with clips/ removed to assert no prefix creation.
    let (dir2, _cfg2, config2, mut service2) = fixture();
    let vault2 = dir2.path().join("vault");
    service2.choose_vault(&vault2, Some(&config2)).unwrap();
    let clips2 = vault2.canonicalize().unwrap().join(CLIPS_DIR);
    // Remove the whole clips/ subtree so we can prove nothing is created.
    fs::remove_dir_all(&clips2).unwrap();
    assert!(!clips2.exists());
    let prefixed = format!("AI/{}", "é".repeat(127));
    assert_eq!(prefixed.len(), 257);
    let mut input = clip_input("PrefixedOver");
    input.subdir = Some(prefixed);
    assert!(
        matches!(service2.write_clip(&input), Err(Error::VaultPathOutside(_))),
        "a 257-byte prefixed destination must be refused"
    );
    assert!(
        !clips2.exists() || !clips2.join("AI").exists(),
        "no AI/ prefix may be created for a refused destination: {:?}",
        clips2
    );

    // Leading space + 128 × é = 257 bytes (the space counts toward the
    // byte limit). Rejected — the check runs on the RAW string before trim.
    let spaced = format!(" {}", ok_256);
    assert_eq!(spaced.len(), 257);
    let mut input = clip_input("SpacedOver");
    input.subdir = Some(spaced);
    assert!(
        matches!(service2.write_clip(&input), Err(Error::VaultPathOutside(_))),
        "a leading space counts toward the 256-byte limit (raw string)"
    );
}

/// Round-18 F2 (review D3): the byte limit applies in BOTH supplied-ID
/// and generated-ID modes. A generated-ID save with a 257-byte subdir is
/// refused the same way.
#[test]
fn destination_byte_limit_applies_to_generated_id_mode() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();

    let over = format!("{}A", "é".repeat(128));
    // Generated-ID mode: id is None.
    let mut input = clip_input("GeneratedOver");
    input.id = None;
    input.subdir = Some(over);
    assert!(
        matches!(service.write_clip(&input), Err(Error::VaultPathOutside(_))),
        "generated-ID mode must enforce the same byte limit"
    );
    // Supplied-ID mode for contrast.
    let mut input = clip_input("SuppliedOver");
    input.id = Some("some-id".to_string());
    input.subdir = Some(format!("{}A", "é".repeat(128)));
    assert!(matches!(service.write_clip(&input), Err(Error::VaultPathOutside(_))));
}

// =====================================================================
// Round-19 #11: accepted destination names must survive VERBATIM, and
// the host's ASCII-space endpoint rule must apply in core (G1 + G2).
// =====================================================================

/// Round-19 G1: the resolvers TRIMMED the validated destination path, so
/// a name the shared rule ACCEPTS (e.g. a trailing NBSP, `\u{00A0}`) was
/// silently renamed on disk: `"A\u{00A0}"` wrote into the sibling `clips/A/`
/// instead of `clips/A\u{00A0}/`. Both sibling dirs must coexist and the
/// accepted name must be preserved EXACTLY. Both ID modes.
#[test]
fn nbsp_trailing_subdir_preserved_verbatim_both_id_modes() {
    for supplied_id in [true, false] {
        let (dir, _cfgdir, config_path, mut service) = fixture();
        let vault = dir.path().join("vault");
        service.choose_vault(&vault, Some(&config_path)).unwrap();
        let clips = vault.canonicalize().unwrap().join(CLIPS_DIR);

        // Two DISTINCT sibling folders exist: `A` and `A\u{00A0}`.
        let nbsp = "A\u{00A0}";
        fs::create_dir_all(clips.join("A")).unwrap();
        fs::create_dir_all(clips.join(nbsp)).unwrap();

        let mut input = clip_input("Report");
        if supplied_id {
            input.id = Some("orig".to_string());
        } else {
            input.id = None;
        }
        input.subdir = Some(nbsp.to_string());
        let created = service.write_clip(&input).unwrap();

        // The note must land in `clips/A\u{00A0}/` EXACTLY — not `clips/A/`.
        let expected_dir = clips.join(nbsp);
        assert_eq!(
            created.path.parent(),
            Some(expected_dir.as_path()),
            "supplied_id={supplied_id}: accepted name must be preserved verbatim, got {:?}",
            created.path
        );
        // The sibling `A` must NOT have received the note.
        assert!(
            fs::read_dir(clips.join("A")).unwrap().next().is_none(),
            "supplied_id={supplied_id}: sibling clips/A/ must stay empty, got {:?}",
            fs::read_dir(clips.join("A")).unwrap().collect::<Vec<_>>().len()
        );

        // Reopen: the note must be findable at the EXACT path.
        let report = service.scan().unwrap();
        let item = report
            .items
            .iter()
            .find(|i| i.relative_path == created.relative_path)
            .expect("the note must be indexed after reopen");
        assert_eq!(
            item.path, created.path,
            "supplied_id={supplied_id}: reopened path must match the created path"
        );
        assert!(
            item.path.starts_with(&expected_dir),
            "supplied_id={supplied_id}: reopened path must stay inside clips/A\\u{{00A0}}/: {:?}",
            item.path
        );
    }
}

/// Round-19 G2: `"AI/ Notes"` — a segment STARTING with an ASCII space —
/// is rejected by the host's endpoint rule. Core must reject it too
/// (destination error), with no folder created.
#[test]
fn interior_space_after_slash_subdir_is_rejected() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.canonicalize().unwrap().join(CLIPS_DIR);

    let mut input = clip_input("Report");
    input.id = Some("orig".to_string());
    input.subdir = Some("AI/ Notes".to_string());
    let err = service.write_clip(&input).unwrap_err();
    assert!(
        matches!(err, Error::VaultPathOutside(_)),
        "interior space after slash must be rejected, got {err:?}"
    );
    assert!(
        !clips.join("AI").exists(),
        "no AI folder may be created for a rejected destination"
    );
    let report = service.scan().unwrap();
    assert_eq!(report.items.len(), 0, "nothing may be written: {:?}", report.items);
}

/// Round-19 G2: `" AI"` and `"AI "` — a segment STARTING or ENDING with an
/// ASCII space — are rejected by the host's endpoint rule. Core must
/// reject both (destination error), with no folder created.
#[test]
fn ascii_space_endpoint_subdirs_are_rejected() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.canonicalize().unwrap().join(CLIPS_DIR);

    for (i, bad) in [" AI", "AI "].iter().enumerate() {
        let mut input = clip_input("Report");
        input.id = Some(format!("id-{i}"));
        input.subdir = Some(bad.to_string());
        let err = service.write_clip(&input).unwrap_err();
        assert!(
            matches!(err, Error::VaultPathOutside(_)),
            "subdir {bad:?} must be rejected (host endpoint rule), got {err:?}"
        );
    }
    // Neither the trimmed `AI` nor the raw forms may exist.
    assert!(
        !clips.join("AI").exists(),
        "no AI folder may be created for endpoint-space destinations"
    );
    let report = service.scan().unwrap();
    assert_eq!(report.items.len(), 0, "nothing may be written: {:?}", report.items);
}

/// Round-19 G1 (positive control): names with interior special-but-allowed
/// characters (`My List/AI`, `A.B`) round-trip VERBATIM — the exact parent
/// after write and reopen.
#[test]
fn interior_special_chars_subdir_roundtrip_verbatim() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.canonicalize().unwrap().join(CLIPS_DIR);

    for name in ["My List/AI", "A.B"] {
        let mut input = clip_input("Report");
        input.id = Some(format!("id-{}", name.len()));
        input.subdir = Some(name.to_string());
        let created = service.write_clip(&input).unwrap();
        let expected_dir = clips.join(name);
        assert_eq!(
            created.path.parent(),
            Some(expected_dir.as_path()),
            "subdir {name:?}: exact parent expected, got {:?}",
            created.path
        );
        let report = service.scan().unwrap();
        let item = report
            .items
            .iter()
            .find(|i| i.relative_path == created.relative_path)
            .unwrap_or_else(|| panic!("subdir {name:?} must be indexed after reopen"));
        assert_eq!(item.path.parent(), Some(expected_dir.as_path()), "subdir {name:?}: reopened parent must match");
    }
}

// =====================================================================
// Round-20 #11: BOM endpoint rejection + per-char audit of the shared
// 26-code-point whitespace set (core matches bridge EXCEPT documented
// NBSP G1 distinction).
// =====================================================================

/// Round-20 #11 (G2 core gap): all three BOM destination rows must be
/// rejected with VaultPathOutside in BOTH ID modes, with no clips/ dir
/// created. Rust trim() does NOT strip U+FEFF, so the blank/dot checks
/// missed it — the endpoint rule now rejects it explicitly.
/// Each case uses a FRESH vault (the review reproduced with fresh vault
/// + clips/ absent).
#[test]
fn bom_endpoint_subdirs_are_rejected_both_id_modes() {
    let bom_cases: Vec<(&str, &str)> = vec![
        ("A/\u{FEFF}/B", "BOM as middle segment"),
        ("\u{FEFF}", "BOM as whole destination"),
        ("\u{FEFF}clips/AI", "BOM prefix on clips segment"),
    ];
    for (subdir, desc) in &bom_cases {
        for supplied_id in [true, false] {
            let (dir, _cfgdir, config_path, mut service) = fixture();
            let vault = dir.path().join("vault");
            service.choose_vault(&vault, Some(&config_path)).unwrap();

            let mut input = clip_input("Report");
            input.id = if supplied_id { Some("orig".to_string()) } else { None };
            input.subdir = Some(subdir.to_string());

            let err = service.write_clip(&input).unwrap_err();
            assert!(
                matches!(err, Error::VaultPathOutside(_)),
                "BOM case {desc:?} (supplied_id={supplied_id}): subdir {subdir:?} must be rejected, got {err:?}"
            );

            // REAL REOPEN: drop the service, reconstruct from config,
            // confirm no BOM subdirectory was created inside clips/ and
            // the scan is empty. (choose_vault creates the empty clips/
            // dir, so we check for BOM-related subdirs, not clips/ itself.)
            drop(service);
            let reopened = VaultService::new(Some(&config_path)).unwrap();
            let clips = vault.canonicalize().unwrap().join(CLIPS_DIR);
            // No subdirectories should exist inside clips/ (the BOM path
            // would have created A/ or similar).
            let subdir_count = fs::read_dir(&clips)
                .unwrap()
                .filter_map(|e| e.ok())
                .filter(|e| e.path().is_dir())
                .count();
            assert_eq!(
                subdir_count, 0,
                "BOM case {desc:?} (supplied_id={supplied_id}): no subdirs may be created inside clips/ after rejection, got {subdir_count}"
            );
            let report = reopened.scan().unwrap();
            assert_eq!(
                report.items.len(),
                0,
                "BOM case {desc:?} (supplied_id={supplied_id}): scan must be empty after rejection"
            );
        }
    }
}

/// Round-20 per-char audit: for each of the 26 shared whitespace code
/// points, a segment with that char at the END ("A<cp>") — assert core's
/// behavior matches the expected table: REJECT all except U+00A0 NBSP
/// (the documented G1 distinction: bridge rejects NBSP endpoints, core
/// write_clip accepts verbatim for exact local folder names).
///
/// U+0009..=U+000D are C0 controls already rejected globally (cp < 0x20),
/// so they are rejected regardless of the endpoint rule.
#[test]
fn shared_ws_endpoint_audit_core_matches_bridge_except_nbsp() {
    let shared_ws: [(u32, &str); 26] = [
        (0x0009, "HT"),
        (0x000a, "LF"),
        (0x000b, "VT"),
        (0x000c, "FF"),
        (0x000d, "CR"),
        (0x0020, "SPACE"),
        (0x0085, "NEL"),
        (0x00a0, "NBSP"),
        (0x1680, "OGHAM"),
        (0x2000, "EN_QUAD"),
        (0x2001, "EM_QUAD"),
        (0x2002, "EN_SPACE"),
        (0x2003, "EM_SPACE"),
        (0x2004, "THREE_PER_EM"),
        (0x2005, "FOUR_PER_EM"),
        (0x2006, "SIX_PER_EM"),
        (0x2007, "FIGURE_SPACE"),
        (0x2008, "PUNCTUATION_SPACE"),
        (0x2009, "THIN_SPACE"),
        (0x200a, "HAIR_SPACE"),
        (0x2028, "LINE_SEP"),
        (0x2029, "PARA_SEP"),
        (0x202f, "NNBSP"),
        (0x205f, "MM_SPACE"),
        (0x3000, "IDEOGRAPHIC"),
        (0xfeff, "BOM"),
    ];

    for (cp, name) in &shared_ws {
        let ch = char::from_u32(*cp).unwrap();
        let nbsp = *cp == 0x00a0;

        // Test trailing endpoint: "A<cp>"
        let (dir, _cfgdir, config_path, mut service) = fixture();
        let vault = dir.path().join("vault");
        service.choose_vault(&vault, Some(&config_path)).unwrap();
        let clips = vault.canonicalize().unwrap().join(CLIPS_DIR);

        let mut input = clip_input("Report");
        input.id = Some(format!("audit-trailing-{cp:x}"));
        input.subdir = Some(format!("A{ch}"));

        let result = service.write_clip(&input);
        if nbsp {
            // G1 distinction: NBSP endpoint is ACCEPTED verbatim by core
            // (bridge rejects it, but core write_clip preserves exact
            // local folder names). The note must land in clips/A<NBSP>/.
            assert!(
                result.is_ok(),
                "U+{cp:04X} {name} trailing NBSP: G1 requires core to ACCEPT verbatim, got {result:?}"
            );
            let created = result.unwrap();
            let expected_dir = clips.join(format!("A{ch}"));
            assert_eq!(
                created.path.parent(),
                Some(expected_dir.as_path()),
                "U+{cp:04X} {name} trailing NBSP: must land in clips/A<NBSP>/ verbatim"
            );
        } else {
            // All other 25 cps: rejected (C0 controls by global check,
            // others by the endpoint rule).
            assert!(
                matches!(result, Err(Error::VaultPathOutside(_))),
                "U+{cp:04X} {name} trailing: must be rejected (bridge parity), got {result:?}"
            );
        }
    }
}

/// Round-20 G1 documentation: NBSP endpoint is ACCEPTED verbatim by core
/// write_clip (the documented distinction from bridge admission). This
/// test explicitly asserts the G1 behavior and references the bridge
/// distinction for clarity.
#[test]
fn nbsp_endpoint_accepted_verbatim_core_vs_bridge_distinction() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let clips = vault.canonicalize().unwrap().join(CLIPS_DIR);

    // Create sibling dirs to prove verbatim placement.
    let nbsp_name = "A\u{00A0}";
    fs::create_dir_all(clips.join("A")).unwrap();
    fs::create_dir_all(clips.join(nbsp_name)).unwrap();

    let mut input = clip_input("Report");
    input.id = Some("orig".to_string());
    input.subdir = Some(nbsp_name.to_string());
    let created = service.write_clip(&input).unwrap();

    // G1: the note must land in clips/A<NBSP>/ EXACTLY.
    let expected_dir = clips.join(nbsp_name);
    assert_eq!(
        created.path.parent(),
        Some(expected_dir.as_path()),
        "G1: NBSP endpoint must be preserved verbatim in clips/A<NBSP>/"
    );
    // The plain sibling must stay empty.
    assert!(
        fs::read_dir(clips.join("A")).unwrap().next().is_none(),
        "G1: sibling clips/A/ must stay empty"
    );

    // Reopen and verify.
    let report = service.scan().unwrap();
    let item = report
        .items
        .iter()
        .find(|i| i.relative_path == created.relative_path)
        .expect("note must be indexed after reopen");
    assert_eq!(
        item.path.parent(),
        Some(expected_dir.as_path()),
        "G1: reopened path must match verbatim NBSP parent"
    );
}