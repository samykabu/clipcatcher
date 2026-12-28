//! M1 fix round 2 (re-review issues 2-5): reproducing tests.
//!
//! Each test reproduces the exact scenario from plan/reviews/m1-rereview.md
//! that the first fix round missed. Each temp dir is created fresh per test
//! (the shared-tempdir PermissionDenied flake seen earlier).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{TimeZone, Utc};
use clipperfeed_core::{
    Error, Frontmatter, ScanReport, VaultItem, VaultService, VaultState, WriteClipInput, CLIPS_DIR,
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
/// Returns the link path when the reparse point was actually created.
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

// ---------- Issue 2: containment ordering ----------

/// Re-review issue 2: "A named destination still calls create_dir_all before
/// checking its resolved path, so even a rejected write can create directories
/// beyond the vault."
#[test]
fn rejected_subdir_create_does_not_mutate_filesystem() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let canonical_vault = vault.canonicalize().unwrap();

    // A lexical traversal through an existing subdir must be rejected AND must
    // not leave any directory behind (old code called ensure_subdir on the
    // unvalidated path first).
    fs::create_dir_all(canonical_vault.join(CLIPS_DIR).join("sub")).unwrap();
    let mut input = clip_input("evil");
    input.subdir = Some("sub/../../escaped-target".to_string());
    let err = service.write_clip(&input).unwrap_err();
    assert!(
        matches!(err, Error::VaultPathOutside(_)),
        "expected VaultPathOutside, got {err:?}"
    );
    // Nothing created beyond the vault, and no stray dirs inside clips/ either.
    assert!(!_dir.path().join("escaped-target").exists());
    assert!(!canonical_vault.join("escaped-target").exists());
    let stray: Vec<String> = fs::read_dir(canonical_vault.join(CLIPS_DIR))
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n == "escaped-target" || n.contains("escaped"))
        .collect();
    assert!(stray.is_empty(), "rejected write left dirs behind: {stray:?}");
}

/// Re-review issue 2: "Canonicalizing the supplied destination before inspecting
/// components also hides links that resolve inside the vault." A subdir that is
/// a junction/symlink pointing at another directory INSIDE the vault must be
/// refused (the old code canonicalized first, saw an inside path, and wrote
/// through the link).
#[test]
fn subdir_inside_vault_but_a_link_is_refused() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let canonical_vault = vault.canonicalize().unwrap();

    let real = canonical_vault.join(CLIPS_DIR).join("real");
    fs::create_dir_all(&real).unwrap();
    let link = canonical_vault.join(CLIPS_DIR).join("alias");
    let Some(link) = make_reparse_point(&link, &real) else {
        eprintln!("skipped: could not create symlink/junction");
        return;
    };

    let mut input = clip_input("through-link");
    input.subdir = Some("alias".to_string());
    let err = service.write_clip(&input).unwrap_err();
    assert!(
        matches!(err, Error::VaultReparsePoint(_) | Error::VaultPathOutside(_)),
        "a link resolving inside the vault must still be refused, got {err:?}"
    );
    // The write must not have landed through the link either.
    assert!(
        fs::read_dir(&real).unwrap().next().is_none(),
        "nothing may be written through a linked subdir"
    );
    let _ = link;
}

/// A junction in place of `clips/` itself, pointing out of the vault: a write is refused as a
/// link (never as a folder that cannot be written, which could pass), and nothing lands outside.
#[test]
fn clips_folder_replaced_by_a_link_is_refused_as_a_link() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let canonical_vault = vault.canonicalize().unwrap();
    service.write_clip(&clip_input("before")).unwrap();
    let outside = dir.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::rename(canonical_vault.join(CLIPS_DIR), canonical_vault.join("clips-away")).unwrap();
    let Some(_link) = make_reparse_point(&canonical_vault.join(CLIPS_DIR), &outside) else {
        eprintln!("skipped: could not create symlink/junction");
        return;
    };
    for service in [&service, &VaultService::new(Some(&config_path)).unwrap()] {
        let err = service.write_clip(&clip_input("through-clips")).unwrap_err();
        assert!(matches!(err, Error::VaultReparsePoint(_)), "a linked clips folder must be refused as a link, got {err:?}");
    }
    assert!(fs::read_dir(&outside).unwrap().next().is_none(), "nothing may be written through a linked clips folder");
}

// ---------- Issue 3: retry-safe replacement ----------

/// Re-review issue 3, exact sequence: write a clip; reopen the service; an
/// external edit happens; retry the same-id write TWICE. Round 1 returned
/// VaultRevisionConflict and populated the baseline through its internal scan;
/// round 2 then succeeded and overwrote the external edit. The failed retry
/// must NOT advance the baseline, so the second retry must conflict too.
#[test]
fn reopen_retry_retry_does_not_overwrite_external_edit() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();

    let mut input = clip_input("Original");
    input.id = Some("retry-id".to_string());
    let first = service.write_clip(&input).unwrap();

    // Reopen: fresh service, no revisions in memory.
    service = VaultService::new(Some(&config_path)).unwrap();
    assert_eq!(service.vault_path(), Some(vault.canonicalize().unwrap().as_path()));

    // External edit, keeping the frontmatter id.
    sleep_for_mtime();
    let edited = Frontmatter {
        id: Some("retry-id".to_string()),
        title: "Edited".to_string(),
        url: String::new(),
        date: String::new(),
        tags: vec![],
        category: None,
        feed_source: None,
        author: None,
        ..Default::default()
    };
    fs::write(
        &first.path,
        edited.to_document("user edit - longer body than before\n"),
    )
    .unwrap();
    let before = fs::read(&first.path).unwrap();

    // Retry 1: must conflict.
    input.title = "Retry".to_string();
    input.body = "would overwrite the user edit\n".to_string();
    let err1 = service.write_clip(&input).unwrap_err();
    assert!(
        matches!(err1, Error::VaultRevisionConflict { .. }),
        "retry 1 must conflict, got {err1:?}"
    );
    // Retry 2 (identical): must conflict AGAIN. The failed retry must not
    // have populated/advanced the baseline through its internal scan.
    let err2 = service.write_clip(&input).unwrap_err();
    assert!(
        matches!(err2, Error::VaultRevisionConflict { .. }),
        "retry 2 must conflict too (baseline must not advance on failure), got {err2:?}"
    );
    let after = fs::read(&first.path).unwrap();
    assert_eq!(before, after, "the external edit must survive both retries");
    assert!(before.starts_with(b"---"));
    assert!(
        String::from_utf8_lossy(&before).contains("user edit"),
        "external content must be intact"
    );
}

/// Issue 3: "New clips are still streamed directly into the final path, so a
/// failed write can leave a partial note." A write that fails partway (the
/// clips directory becomes unwritable between validation and publication)
/// must never leave a partial note or a stranded temp file at the final path.
#[test]
fn failed_new_clip_leaves_no_partial_note() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let canonical_vault = vault.canonicalize().unwrap();
    let clips = canonical_vault.join(CLIPS_DIR);

    // Simulate a failed write: the clips directory loses write permission
    // after the service validated the root, so staging/publishing cannot
    // complete. (Portably: replace clips/ with a file so any create inside
    // is denied; the write must fail without touching the vault.)
    fs::remove_dir(&clips).unwrap();
    fs::write(&clips, "not a dir").unwrap();

    let err = service.write_clip(&clip_input("Partial")).unwrap_err();
    assert!(
        matches!(err, Error::VaultDestinationReadOnly { .. } | Error::Io { .. } | Error::VaultPathOutside(_)),
        "expected a write failure, got {err:?}"
    );

    // No partial note, no stranded temp files anywhere under the vault.
    let names: Vec<String> = fs::read_dir(&canonical_vault)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert!(
        !names.iter().any(|n| n.ends_with(".md") || n.contains(".tmp-")),
        "no partial note or temp file may remain: {names:?}"
    );
    let _ = dir;
}

/// Issue 3: replacement must require an explicit expected revision from the
/// caller instead of lazily trusting whatever the internal scan saw. With an
/// explicit expected_revision that matches, the replace succeeds; one that
/// does not match is refused; the failed compare must not advance anything.
#[test]
fn replacement_requires_matching_expected_revision() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();

    let mut input = clip_input("First");
    input.id = Some("explicit-rev".to_string());
    let first = service.write_clip(&input).unwrap();

    // Caller supplies the revision it observed (from a scan/find_by_id).
    let item = service.find_by_id("explicit-rev").unwrap().unwrap();
    let rev = item.revision.clone();

    input.title = "Second".to_string();
    input.expected_revision = Some(rev.clone());
    let ok = service.write_clip(&input).unwrap();
    assert!(ok.replaced);
    let (fm, _) = Frontmatter::parse_file(&first.path).unwrap();
    assert_eq!(fm.title, "Second");

    // External edit; the caller's expected revision is now stale -> conflict,
    // and a retry with the SAME stale expectation must still conflict.
    sleep_for_mtime();
    let edited = Frontmatter {
        id: Some("explicit-rev".to_string()),
        title: "Edited".to_string(),
        url: String::new(),
        date: String::new(),
        tags: vec![],
        category: None,
        feed_source: None,
        author: None,
        ..Default::default()
    };
    fs::write(
        &first.path,
        edited.to_document("external body that is longer\n"),
    )
    .unwrap();
    input.title = "Third".to_string();
    input.expected_revision = Some(rev); // stale on purpose
    let err1 = service.write_clip(&input).unwrap_err();
    assert!(matches!(err1, Error::VaultRevisionConflict { .. }), "{err1:?}");
    let err2 = service.write_clip(&input).unwrap_err();
    assert!(matches!(err2, Error::VaultRevisionConflict { .. }), "{err2:?}");
    assert!(
        fs::read_to_string(&first.path).unwrap().contains("external body"),
        "external edit must survive"
    );
}

// ---------- Issue 4: readiness persistence ----------

/// Re-review issue 4: "reopening while the configured folder is missing drops
/// the path and reports NotConfigured." The configured path must be retained,
/// and state must distinguish configured-but-missing from NotConfigured.
#[test]
fn reopen_with_missing_folder_keeps_path_and_reports_missing() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let canonical = vault.canonicalize().unwrap();

    // Rename the folder out from under the service, then reopen.
    fs::rename(&vault, dir.path().join("vault-hidden")).unwrap();
    let reopened = VaultService::new(Some(&config_path)).unwrap();

    assert_ne!(
        reopened.state(),
        VaultState::NotConfigured,
        "a configured-but-missing vault must not report NotConfigured"
    );
    assert_eq!(
        reopened.vault_path(),
        Some(canonical.as_path()),
        "the configured path must survive a failed canonicalization"
    );
    assert_eq!(reopened.state(), VaultState::Missing);

    // Restoring the folder makes it usable again without re-choosing.
    fs::rename(dir.path().join("vault-hidden"), &vault).unwrap();
    let restored = VaultService::new(Some(&config_path)).unwrap();
    assert_eq!(restored.state(), VaultState::Ready);
    let result = restored.write_clip(&clip_input("after-restore")).unwrap();
    assert!(result.path.exists());
}

/// Issue 4: "The root-level state also reports Ready for any readable vault
/// without exposing destination write access until an attempted write." Read
/// and write availability are reported separately.
#[test]
fn read_and_write_availability_are_reported_separately() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();

    assert!(service.read_available());
    assert!(service.write_available());

    // Block writes: clips/ becomes a regular file (creation inside denied).
    fs::remove_dir(vault.join(CLIPS_DIR)).unwrap();
    fs::write(vault.join(CLIPS_DIR), "not a dir").unwrap();

    assert!(service.read_available(), "root still readable");
    assert!(
        !service.write_available(),
        "clips/ not writable must be visible before an attempted write"
    );
    assert_eq!(service.state(), VaultState::Ready);
    let err = service.write_clip(&clip_input("x")).unwrap_err();
    assert!(
        matches!(err, Error::VaultDestinationReadOnly { .. } | Error::Io { .. }),
        "{err:?}"
    );

    // Missing root: neither read nor write.
    fs::remove_file(vault.join(CLIPS_DIR)).unwrap();
    fs::remove_dir_all(&vault).unwrap();
    assert!(!service.read_available());
    assert!(!service.write_available());
    assert_eq!(service.state(), VaultState::Missing);
}

// ---------- Issue 5: scan issues ----------

/// Re-review issue 5: "A scratch file with malformed YAML was indexed with a
/// synthetic ID and no ScanIssue, so its original identity can disappear
/// silently." Malformed frontmatter must still index (legacy fallback) BUT
/// record a ScanIssue.
#[test]
fn malformed_frontmatter_is_indexed_with_scan_issue() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();

    // Malformed YAML inside a fence: unclosed mapping.
    fs::write(
        vault.join(CLIPS_DIR).join("scratch.md"),
        "---\nid: real-id\ntitle: [unclosed\n---\nbody\n",
    )
    .unwrap();

    let report = service.scan().unwrap();
    assert_eq!(
        report.items.len(),
        1,
        "legacy fallback must still index the file: {:?}",
        report.items
    );
    assert_eq!(
        report.issues.len(),
        1,
        "malformed frontmatter must be surfaced as an issue: {:?}",
        report.issues
    );
    assert_eq!(
        report.issues[0].path.file_name().and_then(|n| n.to_str()),
        Some("scratch.md")
    );
    assert!(
        !report.issues[0].reason.is_empty(),
        "issue must carry a reason"
    );
}

/// Issue 5: "Directory open failures and directory-entry iteration errors also
/// disappear." An unreadable directory encountered during a scan must surface
/// as a ScanIssue, not be silently skipped. (Simulated portably: a markdown
/// file's parent becomes unreadable is hard on Windows; instead we verify the
/// scan reports issues for read_dir failures by making a directory unreadable
/// where possible, else fall back to the entry-file_type error path already
/// covered. On Windows we can still simulate: replace a subdirectory with a
/// file mid-scan is not feasible single-threaded, so we test the observable
/// contract: a scan whose root directory listing fails surfaces an issue or
/// error, never an empty masquerade.)
#[test]
fn unreadable_directory_surfaces_as_scan_issue() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let canonical_vault = vault.canonicalize().unwrap();

    fs::create_dir_all(canonical_vault.join(CLIPS_DIR).join("locked")).unwrap();
    fs::write(canonical_vault.join(CLIPS_DIR).join("locked").join("inside.md"), "# x").unwrap();

    let locked = canonical_vault.join(CLIPS_DIR).join("locked");
    #[cfg(windows)]
    let mut acl_guard: Option<AclGuard> = None;
    #[cfg(windows)]
        struct AclGuard {
            path: PathBuf,
            spec: String,
        }
        impl AclGuard {
            fn restore(&mut self) {
                let _ = std::process::Command::new("icacls")
                    .args([self.path.to_str().unwrap(), "/remove:d", &self.spec])
                    .status();
            }
        }
        impl Drop for AclGuard {
            fn drop(&mut self) { self.restore(); }
        }
    #[cfg(windows)]
    // Windows: deny listing via an explicit deny ACL entry. The deny is
    // PROVEN by a read attempt failing before the scan runs (rereview-2:
    // the old test checked only icacls's exit code and could false-pass).
    {
        let user = std::env::var("USERNAME").unwrap_or_else(|_| "Everyone".to_string());
        let spec = format!("{user}:(OI)(CI)(RD)");
        let status = std::process::Command::new("icacls")
            .args([locked.to_str().unwrap(), "/deny", &spec])
            .status();
        if !matches!(status, Ok(s) if s.success()) {
            panic!("icacls could not set the deny ACL in this environment");
        }
        // Prove the deny took effect: listing must now fail. If it does
        // not, the ACL did not apply (e.g. inherited permissions dominate)
        // and the test must not proceed to a false assertion.
        let list_err = fs::read_dir(&locked).err().unwrap_or_else(|| {
            panic!("deny ACL did not block direct listing")
        });
        assert_eq!(list_err.raw_os_error(), Some(5), "direct listing error: {list_err:?}");
        acl_guard = Some(AclGuard { path: locked.clone(), spec: user });
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        // Prove the deny took effect.
        if fs::read_dir(&locked).is_ok() {
            eprintln!("skipped: chmod 000 did not block listing in this environment");
            let _ = fs::set_permissions(&locked, fs::Permissions::from_mode(0o755));
            return;
        }
    }

    let report: ScanReport = service.scan().unwrap_or_else(|_| ScanReport {
        items: vec![],
        issues: vec![],
    });
    // Restore permissions so cleanup works.
    #[cfg(windows)]
    if let Some(mut guard) = acl_guard.take() {
        guard.restore();
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&locked, fs::Permissions::from_mode(0o755));
    }

    assert!(
        !report.issues.is_empty(),
        "an unreadable directory must surface as a ScanIssue, got {report:?}"
    );
    assert!(
        report
            .issues
            .iter()
            .any(|i| i.path.to_string_lossy().contains("locked")),
        "issue must name the unreadable directory: {:?}",
        report.issues
    );
    let _ = dir;
}

fn sleep_for_mtime() {
    std::thread::sleep(Duration::from_millis(40));
}

/// Set a file's last-write time to `mtime` (test helper for the
/// same-length-edit-with-restored-mtime probe).
#[cfg(windows)]
fn set_mtime(path: &Path, mtime: std::time::SystemTime) {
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
        fn SetFileTime(
            handle: *mut u8,
            creation: *const i64,
            access: *const i64,
            write: *const i64,
        ) -> i32;
        fn CloseHandle(handle: *mut u8) -> i32;
    }
    fn filetime_to_i64(t: std::time::SystemTime) -> i64 {
        // Windows filetime: 100ns intervals since 1601-01-01.
        const UNIX_EPOCH_FILETIME: i64 = 116_444_736_000_000_000;
        let d = t
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos() as i64;
        UNIX_EPOCH_FILETIME + d / 100
    }
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    // OPEN_EXISTING = 3; FILE_FLAG_BACKUP_SEMANTICS not needed for files.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            0x4000_0000, // FILE_WRITE_ATTRIBUTES
            0x0000_0001 | 0x0000_0002 | 0x0000_0004, // share read/write/delete
            std::ptr::null(),
            3,
            0,
            std::ptr::null(),
        )
    };
    assert!(!handle.is_null(), "could not open file to set mtime");
    let ft = filetime_to_i64(mtime);
    let ok = unsafe { SetFileTime(handle, std::ptr::null(), std::ptr::null(), &ft) };
    unsafe {
        CloseHandle(handle);
    }
    assert_ne!(ok, 0, "SetFileTime failed");
}

#[cfg(not(windows))]
fn set_mtime(path: &Path, mtime: std::time::SystemTime) {
    use std::os::unix::fs::PermissionsExt;
    let _ = (path, mtime);
    // Unix: best effort via utimensat is not exposed in std; the probe's
    // hash check still holds because the edit changes the bytes.
}

// =====================================================================
// Round 3 probes (adversarial re-review 2). Each test reproduces one
// remaining scenario from plan/reviews/m1-rereview2.md. Each test uses
// its OWN temp dir (fixture()).
// =====================================================================

// ---------- Issue 2: containment ordering (round 3) ----------

/// Re-review 2, "Vault boundaries": "With `clips` junctioned outside, it
/// returned false and changed the outside directory's mtime" — the
/// writability probe created and removed a file BEFORE containment was
/// checked. The probe must never touch the filesystem outside the
/// validated root, and a junctioned `clips/` must be refused, not probed.
#[test]
fn write_probe_never_touches_junctioned_outside_clips() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let canonical_vault = vault.canonicalize().unwrap();

    let outside = dir.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    let canonical_outside = outside.canonicalize().unwrap();
    // Record the outside dir's mtime before the probe runs.
    let mtime_before = fs::metadata(&canonical_outside).unwrap().modified().unwrap();

    fs::remove_dir(canonical_vault.join(CLIPS_DIR)).unwrap();
    let Some(link) = make_reparse_point(&canonical_vault.join(CLIPS_DIR), &outside) else {
        eprintln!("skipped: could not create junction/symlink");
        return;
    };

    // The probe must NOT create/remove anything inside the linked target.
    assert!(
        !service.write_available(),
        "clips/ junctioned outside must report not writable"
    );
    let mtime_after = fs::metadata(&canonical_outside).unwrap().modified().unwrap();
    assert_eq!(
        mtime_before, mtime_after,
        "the writability probe must not mutate the outside directory"
    );
    // And a write through the junction must be refused without mutation.
    let err = service.write_clip(&clip_input("through-junction")).unwrap_err();
    assert!(
        matches!(err, Error::VaultReparsePoint(_) | Error::VaultPathOutside(_)),
        "expected a containment refusal, got {err:?}"
    );
    let children: Vec<String> = fs::read_dir(&canonical_outside)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert!(children.is_empty(), "nothing may land outside the vault: {children:?}");
    let _ = link;
}

/// Re-review 2, "Vault boundaries": "Replacing the selected root with a
/// directory symlink pointing elsewhere redirects a successful write:
/// require_root recanonicalizes and trusts the new target." A root that
/// became a reparse point (or redirects) must be REFUSED, never followed.
#[test]
fn replaced_root_symlink_refuses_writes() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();

    // Rename the real folder away and put a directory symlink at the
    // remembered path pointing to a sibling.
    let sibling = dir.path().join("sibling");
    fs::create_dir_all(&sibling).unwrap();
    fs::rename(&vault, dir.path().join("vault-hidden")).unwrap();
    let Some(_link) = make_reparse_point(&vault, &sibling) else {
        eprintln!("skipped: could not create symlink");
        return;
    };

    // Reopen: the remembered root is now a reparse point. Every operation
    // must refuse it instead of silently following it to the sibling.
    // Round-4: the refusal is a typed identity mismatch (the path no longer
    // holds the chosen directory) or a reparse/not-found refusal.
    let reopened = VaultService::new(Some(&config_path)).unwrap();
    let err = reopened.write_clip(&clip_input("redirected")).unwrap_err();
    assert!(
        matches!(
            err,
            Error::VaultReparsePoint(_)
                | Error::VaultNotFound { .. }
                | Error::VaultIdentityMismatch { .. }
        ),
        "a replaced root must be refused, got {err:?}"
    );
    // Nothing may be written into the sibling target.
    let children: Vec<String> = fs::read_dir(&sibling)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert!(children.is_empty(), "write was redirected into the sibling: {children:?}");
}

// ---------- Issue 3: edit preservation (round 3) ----------

/// Re-review 2, "Edit preservation": "A public scan after reopen seeds the
/// externally-edited version as the implicit baseline. A caller holding
/// stale content can then replace it without supplying its original
/// revision." The implicit baseline may only come from THIS service's own
/// observations/writes; a scan must not authorize replacing content the
/// caller never saw.
#[test]
fn public_scan_after_reopen_does_not_authorize_implicit_replace() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();

    let mut input = clip_input("Original");
    input.id = Some("scan-baseline-id".to_string());
    let first = service.write_clip(&input).unwrap();

    // Reopen (fresh service, no memory), then an external edit.
    service = VaultService::new(Some(&config_path)).unwrap();
    sleep_for_mtime();
    let edited = Frontmatter {
        id: Some("scan-baseline-id".to_string()),
        title: "Edited".to_string(),
        url: String::new(),
        date: String::new(),
        tags: vec![],
        category: None,
        feed_source: None,
        author: None,
        ..Default::default()
    };
    fs::write(
        &first.path,
        edited.to_document("user edit after reopen\n"),
    )
    .unwrap();
    let before = fs::read(&first.path).unwrap();

    // A PUBLIC scan (the exact step that seeded the bad baseline in round 2).
    let report = service.scan().unwrap();
    assert_eq!(report.items.len(), 1);

    // Implicit retry with stale content: must CONFLICT. The scan must not
    // have created a baseline that authorizes replacement.
    input.title = "Stale retry".to_string();
    input.body = "would overwrite the unseen edit\n".to_string();
    let err = service.write_clip(&input).unwrap_err();
    assert!(
        matches!(err, Error::VaultRevisionConflict { .. }),
        "implicit replace after a public scan must conflict, got {err:?}"
    );
    let after = fs::read(&first.path).unwrap();
    assert_eq!(before, after, "the external edit must survive");
}

/// Re-review 2, "Edit preservation": "Even an explicit revision allowed a
/// same-length edit with the original modification time restored." The
/// revision must include a content hash so same-length edits are caught.
/// Also: "Deleting the original and retrying with its revision recreates
/// the file" — a replacement whose target is MISSING must be an error,
/// never a recreation.
#[test]
fn same_length_edit_and_missing_target_are_caught() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();

    let mut input = clip_input("Original");
    input.id = Some("hash-rev-id".to_string());
    let first = service.write_clip(&input).unwrap();
    let item = service.find_by_id("hash-rev-id").unwrap().unwrap();
    let rev = item.revision.clone();

    // Same-length external edit with the ORIGINAL mtime restored — the
    // review's exact evasion. Size and mtime look unchanged; only the
    // content hash can catch it.
    sleep_for_mtime();
    let original_bytes = fs::read(&first.path).unwrap();
    let original_mtime = fs::metadata(&first.path).unwrap().modified().unwrap();
    let mut edited = original_bytes.clone();
    // Flip one byte inside the body (after the closing fence) so the
    // document still parses but its content differs at equal length.
    let pos = edited.len() - 1;
    edited[pos] = if edited[pos] == b'a' { b'b' } else { b'a' };
    assert_eq!(edited.len(), original_bytes.len(), "probe needs equal length");
    fs::write(&first.path, &edited).unwrap();
    set_mtime(&first.path, original_mtime);
    // Sanity: the edit is real; size and mtime are back to the original.
    assert_ne!(fs::read(&first.path).unwrap(), original_bytes);
    assert_eq!(fs::metadata(&first.path).unwrap().len(), rev.size_bytes);
    assert_eq!(fs::metadata(&first.path).unwrap().modified().unwrap(), original_mtime);

    input.title = "Second".to_string();
    input.expected_revision = Some(rev.clone());
    let err = service.write_clip(&input).unwrap_err();
    assert!(
        matches!(err, Error::VaultRevisionConflict { .. }),
        "same-length edit must be caught by the content hash, got {err:?}"
    );
    assert_eq!(fs::read(&first.path).unwrap(), edited, "edit must survive");

    // Delete the original, then retry with its revision: must be an error,
    // NEVER a recreation.
    fs::remove_file(&first.path).unwrap();
    input.title = "Third".to_string();
    input.expected_revision = Some(rev);
    let err = service.write_clip(&input).unwrap_err();
    assert!(
        matches!(err, Error::FileNotFound(_) | Error::VaultRevisionConflict { .. } | Error::Io { .. }),
        "replacing a missing target must not recreate it, got {err:?}"
    );
    assert!(
        !first.path.exists(),
        "a replacement must never recreate a deleted file"
    );
    // And no NEW file with that id was created elsewhere either.
    let report = service.scan().unwrap();
    assert!(
        !report.items.iter().any(|i| i.id == "hash-rev-id"),
        "no file may claim the id after a refused replace"
    );
}

/// Re-review 2, "Edit preservation": "Holding an exclusive Windows handle
/// on `protected.md` caused scan error 32, then the retry created a second
/// file with the same ID. Unlocking returned `AmbiguousVaultId`." When the
/// existing file with the id cannot be observed/read, the replacement must
/// FAIL SAFELY — never fall through to new-file creation.
#[test]
fn locked_note_replace_fails_safely_no_duplicate_id() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();

    let mut input = clip_input("Protected");
    input.id = Some("locked-id".to_string());
    let first = service.write_clip(&input).unwrap();

    #[cfg(windows)]
    let _guard = {
        // Exclusive lock: readers (and the scan) fail with sharing violation
        // (error 32). std::fs has no share-mode option, so open the file via
        // CreateFileW with dwShareMode = 0.
        const OPEN_EXISTING: u32 = 3;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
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
        }
        use std::os::windows::ffi::OsStrExt;
        let mut wide: Vec<u16> = first.path.as_os_str().encode_wide().collect();
        wide.push(0);
        // GENERIC_READ | GENERIC_WRITE = 0xC0000000; share_mode 0 = exclusive.
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                0xC000_0000,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                std::ptr::null(),
            )
        };
        assert!(
            !handle.is_null(),
            "could not open the exclusive lock handle for the probe"
        );
        struct Guard(*mut u8);
        impl Drop for Guard {
            fn drop(&mut self) {
                #[link(name = "Kernel32")]
                extern "system" {
                    fn CloseHandle(handle: *mut u8) -> i32;
                }
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
        Guard(handle)
    };

    // Retry with the id: must fail safely, NOT create a second file.
    input.title = "Retry over locked".to_string();
    let err = service.write_clip(&input);
    // Whatever the error kind, the invariant is: no second file with the id.
    if let Ok(result) = &err {
        panic!("replace of an unobservable file must fail, got {result:?}");
    }

    #[cfg(windows)]
    drop(_guard);

    let report = service.scan().unwrap();
    let claimants: Vec<&VaultItem> = report.items.iter().filter(|i| i.id == "locked-id").collect();
    assert_eq!(
        claimants.len(),
        1,
        "exactly one file may claim the id, got {} (duplicate-id regression)",
        claimants.len()
    );
    assert_eq!(claimants[0].path, first.path);
    // Lookup must NOT be ambiguous.
    assert!(service.find_by_id("locked-id").unwrap().is_some());
}

// ---------- Issue 5: scan issues (round 3) ----------

/// Re-review 2, "Scan regression": "A plain Markdown line `----` caused a
/// spurious frontmatter issue because the error check tests a prefix while
/// the parser expects a fence line." The scan's issue detection must match
/// the parser exactly: a plain note containing `----` (or any dash line
/// that is not an exact `---` fence) must NOT be flagged.
#[test]
fn plain_note_with_dashes_is_not_flagged() {
    let (_dir, _cfgdir, config_path, mut service) = fixture();
    let vault = _dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();

    // A plain note whose first line starts with `----` (prefix of a fence,
    // but NOT a fence line itself).
    fs::write(
        vault.join(CLIPS_DIR).join("dashes.md"),
        "----\n# Heading\n\nSome ---- dashes in a table.\n",
    )
    .unwrap();
    // A note with an exact `---` first line but no closing fence IS a
    // frontmatter attempt and must still be flagged (parser behavior).
    fs::write(
        vault.join(CLIPS_DIR).join("unclosed.md"),
        "---\ntitle: T\n",
    )
    .unwrap();

    let report = service.scan().unwrap();
    assert_eq!(report.items.len(), 2, "both notes must be indexed");
    let dash_issue = report.issues.iter().any(|i| {
        i.path
            .file_name()
            .map(|n| n == "dashes.md")
            .unwrap_or(false)
    });
    assert!(
        !dash_issue,
        "a plain `----` line must not raise a frontmatter issue: {:?}",
        report.issues
    );
    let unclosed = report.issues.iter().any(|i| {
        i.path
            .file_name()
            .map(|n| n == "unclosed.md")
            .unwrap_or(false)
    });
    assert!(
        unclosed,
        "an unclosed fence attempt must still be flagged: {:?}",
        report.issues
    );
}

/// Re-review 2, "Scan regression": "entries.flatten() still drops
/// directory-iterator errors." The scan must surface per-entry iteration
/// failures instead of silently skipping them. (Simulated portably by
/// asserting the observable contract: a scan of a directory containing a
/// file that fails `file_type()` or iteration surfaces an issue or the
/// scan errors — never a silent empty success. On Windows we simulate the
/// entry-iterator error path with a locked directory whose entries cannot
/// be stat'd.)
#[test]
fn directory_iterator_errors_are_surfaced() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let canonical_vault = vault.canonicalize().unwrap();

    fs::create_dir_all(canonical_vault.join(CLIPS_DIR).join("sub")).unwrap();
    fs::write(canonical_vault.join(CLIPS_DIR).join("sub").join("note.md"), "# n").unwrap();

    // A scan must index the note AND, when any directory cannot be opened
    // mid-scan, surface that failure. Portable simulation: make the `sub`
    // directory unreadable (unix) / deny listing (windows), then scan.
    let sub = canonical_vault.join(CLIPS_DIR).join("sub");
    #[cfg(windows)]
    {
        let user = std::env::var("USERNAME").unwrap_or_else(|_| "Everyone".to_string());
        let spec = format!("{user}:(OI)(CI)(RD)");
        let status = std::process::Command::new("icacls")
            .args([sub.to_str().unwrap(), "/deny", &spec])
            .status();
        if !matches!(status, Ok(s) if s.success()) {
            eprintln!("skipped: could not set deny ACL for iterator-error probe");
            return;
        }
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&sub, fs::Permissions::from_mode(0o000)).unwrap();
    }

    let result = service.scan();
    // Restore before asserting so cleanup works on every path.
    #[cfg(windows)]
    {
        let user = std::env::var("USERNAME").unwrap_or_else(|_| "Everyone".to_string());
        let spec = format!("{user}:(OI)(CI)(RD)");
        let _ = std::process::Command::new("icacls")
            .args([sub.to_str().unwrap(), "/remove:d", &spec])
            .status();
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&sub, fs::Permissions::from_mode(0o755));
    }

    match result {
        Ok(report) => {
            // The unreadable sub directory must appear as an issue (the
            // scan continues elsewhere); the note itself is not indexed.
            assert!(
                report
                    .issues
                    .iter()
                    .any(|i| i.path.to_string_lossy().contains("sub")),
                "iterator/open failure must surface as an issue: {:?}",
                report.issues
            );
        }
        Err(e) => {
            // Erroring out is also acceptable (never a silent empty scan).
            let _ = e;
        }
    }
    let _ = dir;
}

/// Re-review 2, "Scan regression": "ID lookup discards scan issues." When
/// a scan issue affects the lookup of the requested id (a directory that
/// could not be opened/iterated may hide a file claiming that id),
/// find_by_id must not silently answer "none" as if the scan were complete.
#[test]
fn find_by_id_does_not_hide_scan_issues_for_that_id() {
    let (dir, _cfgdir, config_path, mut service) = fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let canonical_vault = vault.canonicalize().unwrap();

    // A note claiming an id inside a subdirectory, then make that directory
    // unopenable: the scan cannot see the note, and find_by_id must not
    // answer "none" from the partial scan.
    let sub = canonical_vault.join(CLIPS_DIR).join("hid");
    fs::create_dir_all(&sub).unwrap();
    fs::write(
        sub.join("hidden.md"),
        "---\nid: lookup-id\ntitle: T\n---\nbody\n",
    )
    .unwrap();

    #[cfg(windows)]
    {
        let user = std::env::var("USERNAME").unwrap_or_else(|_| "Everyone".to_string());
        let spec = format!("{user}:(OI)(CI)(RD)");
        let status = std::process::Command::new("icacls")
            .args([sub.to_str().unwrap(), "/deny", &spec])
            .status();
        if !matches!(status, Ok(s) if s.success()) {
            eprintln!("skipped: could not set deny ACL for lookup-issue probe");
            return;
        }
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&sub, fs::Permissions::from_mode(0o000)).unwrap();
    }

    let found = service.find_by_id("lookup-id");

    // Restore before asserting so cleanup works on every path.
    #[cfg(windows)]
    {
        let user = std::env::var("USERNAME").unwrap_or_else(|_| "Everyone".to_string());
        let spec = format!("{user}:(OI)(CI)(RD)");
        let _ = std::process::Command::new("icacls")
            .args([sub.to_str().unwrap(), "/remove:d", &spec])
            .status();
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&sub, fs::Permissions::from_mode(0o755));
    }

    match found {
        // Acceptable: the lookup errors because the scan was incomplete.
        Err(_) => {}
        // NOT acceptable: a confident "none" (or a hit) from a scan that
        // could not open a directory that may hide the id.
        Ok(other) => panic!(
            "find_by_id must not answer from a partial scan, got {other:?}"
        ),
    }
    let _ = dir;
}
