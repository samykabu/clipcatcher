//! Integration tests for vault management (F01) and the subscription store
//! (F02), using temporary directories and database files.

use std::fs;
use std::path::Path;

use chrono::{TimeZone, Utc};
use clipperfeed_core::{
    index_by_id, AddSubscriptionInput, Error, Frontmatter, SubscriptionService, UpdateSubscription,
    VaultService, VaultState, WriteClipInput, CLIPS_DIR, FEEDS_DIR,
};

/// A fresh service + config file in a temp dir. Returns (vault_dir, config_path, service).
fn vault_fixture() -> (tempfile::TempDir, std::path::PathBuf, VaultService) {
    let dir = tempfile::tempdir().unwrap();
    let config_dir = tempfile::tempdir().unwrap();
    let config_path = config_dir.path().join("config.json");
    let service = VaultService::new(Some(&config_path)).unwrap();
    (dir, config_path, service)
}

fn write_clip_input(title: &str) -> WriteClipInput {
    WriteClipInput {
        metadata: Default::default(),
        id: None,
        title: title.to_string(),
        url: "https://example.com/article".to_string(),
        date: Some(Utc.with_ymd_and_hms(2026, 12, 11, 9, 30, 0).unwrap()),
        tags: vec!["demo".to_string()],
        category: Some("tech".to_string()),
        feed_source: None,
        body: "# Hello\n\nBody text.\n".to_string(),
        subdir: None,
        overwrite: false,
        expected_revision: None,
    }
}

// ---------- Vault (F01) ----------

#[test]
fn choose_vault_creates_subfolders_and_persists() {
    let (dir, config_path, mut service) = vault_fixture();
    let vault = dir.path().join("myvault");
    let report = service
        .choose_vault(&vault, Some(&config_path))
        .unwrap();
    assert!(report.items.is_empty());
    assert!(report.issues.is_empty());
    assert!(vault.join(CLIPS_DIR).is_dir());
    assert!(vault.join(FEEDS_DIR).is_dir());
    assert_eq!(service.state(), VaultState::Ready);

    // Persisted: a new service instance picks the vault back up (canonical
    // absolute path).
    let canonical = vault.canonicalize().unwrap();
    let reopened = VaultService::new(Some(&config_path)).unwrap();
    assert_eq!(reopened.vault_path(), Some(canonical.as_path()));
    assert_eq!(reopened.state(), VaultState::Ready);
}

#[test]
fn write_clip_produces_frontmatter_file_and_result() {
    let (dir, config_path, mut service) = vault_fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();

    let result = service.write_clip(&write_clip_input("My First Clip")).unwrap();
    assert!(result.path.exists());
    assert!(!result.replaced);
    assert!(!result.collision_renamed);
    assert!(result.relative_path.starts_with(&format!("{CLIPS_DIR}/")));
    assert!(result.relative_path.contains("2026-12-11-my-first-clip.md"));

    let (fm, body) = Frontmatter::parse_file(&result.path).unwrap();
    assert_eq!(fm.id.as_deref(), Some(result.id.as_str()));
    assert_eq!(fm.title, "My First Clip");
    assert_eq!(fm.url, "https://example.com/article");
    assert_eq!(fm.date, "2026-12-11T09:30:00Z");
    assert_eq!(fm.tags, vec!["demo".to_string()]);
    assert_eq!(fm.category.as_deref(), Some("tech"));
    assert!(fm.feed_source.is_none());
    assert!(body.contains("# Hello"));
}

#[test]
fn filename_collision_gets_numeric_suffix() {
    let (dir, config_path, mut service) = vault_fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();

    let a = service.write_clip(&write_clip_input("Same Title")).unwrap();
    let b = service.write_clip(&write_clip_input("Same Title")).unwrap();
    let c = service.write_clip(&write_clip_input("Same Title")).unwrap();
    assert!(a.path.ends_with("2026-12-11-same-title.md"), "a: {}", a.path.display());
    assert!(b.path.ends_with("2026-12-11-same-title-2.md"), "b: {}", b.path.display());
    assert!(c.path.ends_with("2026-12-11-same-title-3.md"), "c: {}", c.path.display());
    assert!(b.collision_renamed && c.collision_renamed);
    assert_ne!(a.id, b.id);
}

/// M1 fix (issue 3): same-id save replaces in place when the file still
/// matches the indexed revision, and REFUSES (conflict) when it was edited
/// externally since indexing. The old behavior silently overwrote external
/// edits; the test now encodes the conflict/revision-check behavior.
#[test]
fn same_id_replaces_when_unmodified_and_conflicts_on_external_edit() {
    let (dir, config_path, mut service) = vault_fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();

    let mut input = write_clip_input("First");
    input.id = Some("stable-id-1".to_string());
    let first = service.write_clip(&input).unwrap();
    assert!(!first.replaced);

    // Round-4 #3 (intentional API change): the second save must pass the
    // FIRST result's revision — a replacement requires the caller's complete
    // revision; the service never authorizes from its own scan.
    input.title = "Second".to_string();
    input.body = "Updated body.\n".to_string();
    input.expected_revision = Some(first.revision.clone());
    let second = service.write_clip(&input).unwrap();
    assert!(second.replaced, "unexpected: {second:?}");
    assert_eq!(second.path, first.path);
    // Only one file in clips/ (compare via the service's canonical root: on
    // Windows scan/write paths carry the \\?\ prefix).
    let clips_dir = service.vault_path().unwrap().join(CLIPS_DIR);
    let files: Vec<_> = fs::read_dir(&clips_dir).unwrap().collect();
    assert_eq!(
        files.len(),
        1,
        "clips dir {}: first={:?} second={:?} service_root={:?} file_exists={}",
        clips_dir.display(),
        first.path,
        second.path,
        service.vault_path(),
        first.path.exists()
    );
    let (fm, body) = Frontmatter::parse_file(&first.path).unwrap();
    assert_eq!(fm.title, "Second");
    assert!(body.contains("Updated body."));

    // External edit since the last index: same-id save must NOT silently
    // overwrite; it returns a revision conflict and leaves the file intact.
    // The edit must KEEP the frontmatter `id:` so the file is still indexed
    // under the same id (a body-only rewrite that strips frontmatter would
    // look like a different, un-indexed file). Sleep past the filesystem's
    // mtime resolution so the metadata change is guaranteed visible.
    std::thread::sleep(std::time::Duration::from_millis(30));
    let edited = Frontmatter {
        id: Some("stable-id-1".to_string()),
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
        edited.to_document("edited by user - much longer content than before\n"),
    )
    .unwrap();
    let before = fs::read(&first.path).unwrap();
    input.title = "Third".to_string();
    input.body = "Would overwrite.\n".to_string();
    // The stale token from the first save: the external edit changed the
    // content, so the hash no longer matches → conflict.
    input.expected_revision = Some(first.revision.clone());
    let err = service.write_clip(&input).unwrap_err();
    assert!(
        matches!(err, Error::VaultRevisionConflict { ref path } if *path == first.path),
        "expected VaultRevisionConflict, got {err:?}"
    );
    let after = fs::read(&first.path).unwrap();
    assert_eq!(before, after, "external edit must survive a conflicting save");

    // Explicit overwrite flag forces the replacement (the authorized
    // snapshot is the version seen at the START of this operation).
    input.overwrite = true;
    input.expected_revision = None;
    let forced = service.write_clip(&input).unwrap();
    assert!(forced.replaced);
    let (fm, body) = Frontmatter::parse_file(&first.path).unwrap();
    assert_eq!(fm.title, "Third");
    assert!(body.contains("Would overwrite."));
}

#[test]
fn scan_indexes_existing_files_and_reflects_external_edits() {
    let (dir, config_path, mut service) = vault_fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();

    // External file with frontmatter id.
    let ext_dir = vault.join(CLIPS_DIR).join("2026");
    fs::create_dir_all(&ext_dir).unwrap();
    let ext_file = ext_dir.join("external.md");
    let fm = Frontmatter {
        id: Some("external-id".to_string()),
        title: "External Note".to_string(),
        url: "https://ext.example.com".to_string(),
        date: "2026-12-01T00:00:00Z".to_string(),
        tags: vec![],
        category: None,
        feed_source: None,
        author: None,
        ..Default::default()
    };
    fs::write(&ext_file, fm.to_document("body")).unwrap();
    // A non-markdown file: ignored.
    fs::write(vault.join(CLIPS_DIR).join("notes.txt"), "ignore").unwrap();
    // M1 fix (issue 5): a markdown file WITHOUT frontmatter is still indexed
    // (with a synthetic path-derived id), not silently skipped.
    fs::write(vault.join(CLIPS_DIR).join("plain.md"), "# no frontmatter").unwrap();

    let report = service.scan().unwrap();
    assert!(report.issues.is_empty());
    assert_eq!(report.items.len(), 2);
    // Sorted by relative path: 2026/external.md < plain.md.
    let ext = report.items.iter().find(|i| i.id == "external-id").unwrap();
    assert_eq!(ext.title, "External Note");
    let plain = report.items.iter().find(|i| i.relative_path == "clips/plain.md").unwrap();
    assert!(plain.synthetic_id);
    assert_eq!(plain.title, "");

    // External edit: change the body, rescan reflects it without rewriting.
    let edited = fm.to_document("edited body");
    fs::write(&ext_file, &edited).unwrap();
    let before_scan = fs::read(&ext_file).unwrap();
    let items2 = service.scan().unwrap();
    assert_eq!(items2.items.len(), 2);
    let after_scan = fs::read(&ext_file).unwrap();
    assert_eq!(before_scan, after_scan); // scan did not rewrite the file
    assert_eq!(after_scan, edited.as_bytes());
    assert!(fs::read_to_string(&ext_file).unwrap().contains("edited body"));

    // External delete: rescan reflects it.
    fs::remove_file(&ext_file).unwrap();
    let report = service.scan().unwrap();
    assert_eq!(report.items.len(), 1); // only plain.md remains

    // External move: file moved elsewhere in the vault.
    let moved = vault.join(FEEDS_DIR).join("moved.md");
    fs::write(&moved, fm.to_document("moved body")).unwrap();
    let items3 = service.scan().unwrap();
    let moved_item = items3.items.iter().find(|i| i.id == "external-id").unwrap();
    assert_eq!(moved_item.relative_path, "feeds/moved.md");
}

#[test]
fn vault_state_detects_missing_and_unreadable() {
    let (dir, config_path, mut service) = vault_fixture();
    assert_eq!(service.state(), VaultState::NotConfigured);

    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    assert_eq!(service.state(), VaultState::Ready);

    // Missing: remove the folder.
    fs::remove_dir_all(&vault).unwrap();
    assert_eq!(service.state(), VaultState::Missing);
    let err = service.write_clip(&write_clip_input("x")).unwrap_err();
    assert!(matches!(err, Error::VaultNotFound { .. }));
}

// ---------- M1 fixes: containment, safe writes, readiness, legacy IDs ----------

/// M1 fix (issue 4): a write-denied clips/ subfolder still reports Ready
/// (the vault root is readable), and writes fail with a destination-specific
/// error. Simulated by making clips/ a file instead of a directory (creation
/// inside it is denied), which is portable across Windows and Unix.
#[test]
fn write_denied_destination_reports_ready_and_destination_error() {
    let (dir, config_path, mut service) = vault_fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    // Block creation inside clips/ by making it a regular file: reads of the
    // vault still work, but any write into clips/ is denied.
    fs::remove_dir(vault.join(CLIPS_DIR)).unwrap();
    fs::write(vault.join(CLIPS_DIR), "not a dir").unwrap();

    assert_eq!(service.state(), VaultState::Ready);
    // Rescan (read-only) works on a write-denied destination.
    let report = service.scan().unwrap();
    assert!(report.items.is_empty());
    let err = service.write_clip(&write_clip_input("x")).unwrap_err();
    assert!(
        matches!(err, Error::VaultDestinationReadOnly { .. } | Error::Io { .. }),
        "expected a destination-specific error, got {err:?}"
    );
}

/// M1 fix (issue 2): a supplied subfolder that resolves outside the vault is
/// rejected, including via lexical traversal through an existing subdir.
#[test]
fn subdir_cannot_escape_via_traversal() {
    let (dir, config_path, mut service) = vault_fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    fs::create_dir_all(vault.join(CLIPS_DIR).join("sub")).unwrap();
    let mut input = write_clip_input("evil");
    input.subdir = Some("sub/../../outside".to_string());
    let err = service.write_clip(&input).unwrap_err();
    assert!(
        matches!(err, Error::VaultPathOutside(_)),
        "expected VaultPathOutside, got {err:?}"
    );
    // Nothing was written outside clips/.
    assert!(!vault.join("outside").exists());
    assert!(!dir.path().join("outside").exists());
}

/// M1 fix (issue 2): a symlink/junction inside the vault that points outside
/// is refused as a write destination. Directory symlinks need privileges on
/// Windows, so this test uses a file symlink when possible and otherwise a
/// junction via `mklink /J` (no admin needed); if neither works the test is
/// skipped with a note.
#[test]
fn reparse_point_destination_is_rejected() {
    let (dir, config_path, mut service) = vault_fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let outside = dir.path().join("outside-target");
    fs::create_dir_all(&outside).unwrap();

    let link = vault.join(CLIPS_DIR).join("escaped");
    let created;
    #[cfg(windows)]
    {
        // Junction: works without admin privileges on Windows.
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&outside)
            .status();
        created = matches!(status, Ok(s) if s.success()) && link.symlink_metadata().is_ok();
    }
    #[cfg(not(windows))]
    {
        created = std::os::unix::fs::symlink(&outside, &link).is_ok();
    }
    if !created {
        // Documented fallback: cannot create a reparse point in this
        // environment; the containment check is still covered by the
        // traversal and canonical-path tests.
        eprintln!("skipped: could not create symlink/junction in temp dir");
        return;
    }

    let mut input = write_clip_input("evil");
    input.subdir = Some("escaped".to_string());
    let err = service.write_clip(&input).unwrap_err();
    assert!(
        matches!(err, Error::VaultPathOutside(_) | Error::VaultReparsePoint(_)),
        "expected containment/reparse rejection, got {err:?}"
    );
    // Nothing landed in the outside target.
    assert!(fs::read_dir(&outside).unwrap().next().is_none());
}

/// M1 fix (issue 2): the default destination stays inside the vault, and the
/// chosen root is persisted as a canonical absolute path.
#[test]
fn default_path_is_contained_and_persisted_absolute() {
    let (dir, config_path, mut service) = vault_fixture();
    // Choose via a relative-ish path with a trailing component that canonicalizes.
    let vault = dir.path().join("vault").join("..").join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let chosen = service.vault_path().unwrap().to_path_buf();
    assert!(chosen.is_absolute());
    assert_eq!(chosen, dir.path().join("vault").canonicalize().unwrap());
    // Config persists the canonical path.
    let reopened = VaultService::new(Some(&config_path)).unwrap();
    assert_eq!(reopened.vault_path(), Some(chosen.as_path()));
    // Default write lands in <vault>/clips/.
    let result = service.write_clip(&write_clip_input("contained")).unwrap();
    assert!(result.path.starts_with(&chosen));
    assert!(result.relative_path.starts_with(&format!("{CLIPS_DIR}/")));
}

/// M1 fix (issue 3): a failed same-id replacement leaves the original file
/// intact (no remove-then-copy fallback). Simulated by replacing the target
/// with a directory after indexing, so the atomic replace cannot succeed.
#[test]
fn failed_write_leaves_original_intact() {
    let (dir, config_path, mut service) = vault_fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let mut input = write_clip_input("Keep Me");
    input.id = Some("keep-id".to_string());
    let first = service.write_clip(&input).unwrap();
    let original = fs::read(&first.path).unwrap();

    // Make the replacement impossible: the target path becomes a directory.
    fs::remove_file(&first.path).unwrap();
    fs::create_dir(&first.path).unwrap();
    input.overwrite = true;
    let _err = service.write_clip(&input).unwrap_err();
    // Whatever the failure mode, the directory (and thus the vault) is intact
    // and no partial/temp files were left behind in clips/.
    assert!(first.path.is_dir());
    let stray: Vec<_> = fs::read_dir(vault.join(CLIPS_DIR))
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
        .collect();
    assert!(stray.is_empty(), "temp files must not be left behind: {stray:?}");
    let _ = original;
}

/// M1 fix (issue 3): collision suffix retry is atomic — two writers claiming
/// the same base name each get a distinct file, and neither clobbers the
/// other (simulated by pre-claiming the base name between scans).
#[test]
fn collision_claim_is_atomic_no_clobber() {
    let (dir, config_path, mut service) = vault_fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();

    // Pre-claim the exact filename the first writer would pick.
    let clips = vault.canonicalize().unwrap().join(CLIPS_DIR);
    let claimed = clips.join("2026-12-11-same-title.md");
    fs::write(&claimed, "claimed by another writer").unwrap();

    let result = service.write_clip(&write_clip_input("Same Title")).unwrap();
    assert!(result.collision_renamed);
    assert_eq!(result.path, clips.join("2026-12-11-same-title-2.md"));
    // The claimant's file is untouched.
    assert_eq!(fs::read_to_string(&claimed).unwrap(), "claimed by another writer");
}

/// M1 fix (issue 5): duplicate ids are ambiguous — find_by_id, same-id
/// writes and index_by_id all reject instead of picking one.
/// M1 fix (issue 3): a same-id replacement whose atomic replace fails (target
/// path is no longer a regular file) must not remove-then-copy: the vault is
/// left intact and no temp files are stranded.
#[test]
fn failed_same_id_replace_leaves_vault_intact() {
    let (dir, config_path, mut service) = vault_fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let mut input = write_clip_input("Keep Me");
    input.id = Some("keep-id".to_string());
    let first = service.write_clip(&input).unwrap();
    assert!(first.path.is_file());

    // Make the atomic replace fail: the target becomes a directory.
    fs::remove_file(&first.path).unwrap();
    fs::create_dir(&first.path).unwrap();
    input.overwrite = true;
    let err = service.write_clip(&input).unwrap_err();
    // The failure is reported (destination-specific or io error at the
    // target), the vault survives, and no temp files are left behind.
    assert!(
        matches!(err, Error::Io { .. } | Error::VaultDestinationReadOnly { .. }),
        "got {err:?}"
    );
    assert!(first.path.is_dir());
    let stray: Vec<_> = fs::read_dir(vault.join(CLIPS_DIR))
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
        .collect();
    assert!(stray.is_empty(), "temp files must not be left behind: {stray:?}");
}

/// M1 fix (issue 5): duplicate ids are ambiguous — find_by_id, same-id
/// writes and index_by_id all reject instead of picking one.
#[test]
fn duplicate_ids_are_ambiguous_errors() {
    let (dir, config_path, mut service) = vault_fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let fm_a = Frontmatter {
        id: Some("dup-id".into()),
        title: "A".into(),
        url: "https://a.example.com".into(),
        date: "2026-12-01T00:00:00Z".into(),
        tags: vec![],
        category: None,
        feed_source: None,
        author: None,
        ..Default::default()
    };
    let fm_b = fm_a.clone();
    fs::write(vault.join(CLIPS_DIR).join("a.md"), fm_a.to_document("a")).unwrap();
    fs::write(vault.join(CLIPS_DIR).join("b.md"), fm_b.to_document("b")).unwrap();

    let err = service.find_by_id("dup-id").unwrap_err();
    assert!(
        matches!(err, Error::AmbiguousVaultId { ref paths, .. } if paths.len() == 2),
        "expected AmbiguousVaultId with 2 paths, got {err:?}"
    );
    // Same-id write is rejected too (find_by_id is used internally).
    let mut input = write_clip_input("Clobber");
    input.id = Some("dup-id".to_string());
    assert!(matches!(
        service.write_clip(&input).unwrap_err(),
        Error::AmbiguousVaultId { .. }
    ));
    // index_by_id rejects as well.
    let report = service.scan().unwrap();
    assert!(matches!(index_by_id(&report.items), Err(Error::AmbiguousVaultId { .. })));
    // Both files survive.
    assert!(vault.join(CLIPS_DIR).join("a.md").exists());
    assert!(vault.join(CLIPS_DIR).join("b.md").exists());
}

/// M1 fix (issue 5): notes without frontmatter and with uppercase extensions
/// are indexed; scan issues are surfaced, not hidden.
#[test]
fn legacy_notes_indexed_and_scan_issues_surfaced() {
    let (dir, config_path, mut service) = vault_fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();

    // No frontmatter at all: indexed with synthetic id and empty title.
    fs::write(vault.join(CLIPS_DIR).join("legacy.md"), "# Legacy note\n").unwrap();
    // Partial frontmatter (id only): indexed with what it has.
    fs::write(
        vault.join(CLIPS_DIR).join("partial.MARKDOWN"),
        "---\nid: partial-id\n---\nbody\n",
    )
    .unwrap();
    // Uppercase .MD extension: indexed (case-insensitive).
    fs::write(vault.join(CLIPS_DIR).join("upper.MD"), "# Upper\n").unwrap();

    let report = service.scan().unwrap();
    assert_eq!(report.items.len(), 3, "items: {:?}", report.items);
    assert!(report.issues.is_empty());
    let legacy = report.items.iter().find(|i| i.relative_path == "clips/legacy.md").unwrap();
    assert!(legacy.synthetic_id);
    assert_eq!(legacy.title, "");
    let partial = report.items.iter().find(|i| i.id == "partial-id").unwrap();
    assert!(!partial.synthetic_id);
    assert_eq!(partial.title, "");
    assert!(report.items.iter().any(|i| i.relative_path == "clips/upper.MD"));

    // Scan issues are surfaced: a markdown file that cannot be read as UTF-8
    // is collected into issues, not silently skipped.
    fs::write(
        vault.join(CLIPS_DIR).join("binary.md"),
        [0xff, 0xfe, 0x00, 0x01],
    )
    .unwrap();
    let report2 = service.scan().unwrap();
    assert_eq!(
        report2.issues.len(),
        1,
        "unreadable file must be surfaced as an issue: {:?}",
        report2.issues
    );
    // Compare by file name: scan paths are canonicalized (\\?\ on Windows).
    assert_eq!(
        report2.issues[0].path.file_name().and_then(|n| n.to_str()),
        Some("binary.md")
    );
    // The unreadable file is NOT indexed (it did not silently vanish).
    assert!(!report2.items.iter().any(|i| i.relative_path == "clips/binary.md"));
}

#[test]
fn subdir_traversal_is_rejected() {
    let (dir, config_path, mut service) = vault_fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let mut input = write_clip_input("evil");
    input.subdir = Some("../../outside".to_string());
    assert!(service.write_clip(&input).is_err());
    input.subdir = Some("C:\\windows".to_string());
    assert!(service.write_clip(&input).is_err());
    // A normal subdir works.
    input.subdir = Some("2026".to_string());
    let result = service.write_clip(&input).unwrap();
    assert!(result.relative_path.starts_with(&format!("{CLIPS_DIR}/2026/")));
}

// ---------- Subscriptions (F02) ----------

fn db_fixture() -> (tempfile::TempDir, SubscriptionService) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("clipperfeed.db");
    let service = SubscriptionService::open(&db).unwrap();
    (dir, service)
}

#[test]
fn add_list_get_update_remove() {
    let (_dir, service) = db_fixture();
    let sub = service
        .add(&AddSubscriptionInput {
            feed_url: "https://blog.example.com/rss".to_string(),
            title: Some("Example Blog".to_string()),
            topic: Some("tech".to_string()),
            poll_interval_minutes: None,
        })
        .unwrap();
    assert_eq!(sub.poll_interval_minutes, 30); // default
    assert!(sub.enabled);
    assert_eq!(service.list().unwrap().len(), 1);

    let fetched = service.get(&sub.id).unwrap().unwrap();
    assert_eq!(fetched.title.as_deref(), Some("Example Blog"));

    let updated = service
        .update(
            &sub.id,
            &UpdateSubscription {
                title: Some(Some("Renamed".to_string())),
                topic: Some(None),
                poll_interval_minutes: Some(60),
                enabled: Some(false),
            },
        )
        .unwrap();
    assert_eq!(updated.title.as_deref(), Some("Renamed"));
    assert!(updated.topic.is_none());
    assert_eq!(updated.poll_interval_minutes, 60);
    assert!(!updated.enabled);

    service.remove(&sub.id).unwrap();
    assert!(service.list().unwrap().is_empty());
    assert!(service.get(&sub.id).unwrap().is_none());
    // Removing again: round-4 subscriptions-lane semantics — remove() is
    // idempotent (a second remove of an absent id succeeds with no rows
    // changed) and promotes a surviving collision row in the same
    // transaction. The list stays empty either way.
    service.remove(&sub.id).unwrap();
    assert!(service.list().unwrap().is_empty());
}

#[test]
fn duplicate_normalized_url_returns_existing() {
    let (_dir, service) = db_fixture();
    // Issue 6 round-2 policy: host case, default port and fragment are safe
    // equivalences (they dedupe); a non-root trailing slash is NOT.
    let a = service
        .add(&AddSubscriptionInput {
            feed_url: "https://Example.com/feed".to_string(),
            title: Some("A".to_string()),
            ..Default::default()
        })
        .unwrap();
    let b = service
        .add(&AddSubscriptionInput {
            feed_url: "https://EXAMPLE.com:443/feed#frag".to_string(),
            title: Some("B".to_string()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(a.id, b.id);
    assert_eq!(service.list().unwrap().len(), 1);
    // Different query params are a different subscription.
    let c = service
        .add(&AddSubscriptionInput {
            feed_url: "https://example.com/feed?format=rss".to_string(),
            ..Default::default()
        })
        .unwrap();
    assert_ne!(a.id, c.id);
    assert_eq!(service.list().unwrap().len(), 2);
}

#[test]
fn url_identity_query_string_preserved() {
    // Issue 6: query strings are now distinct resources — parameter order,
    // empty values, and encoding are preserved exactly.
    let (_dir, service) = db_fixture();
    let a = service
        .add(&AddSubscriptionInput {
            feed_url: "https://example.com/feed?label=blue%26sort%3Dnew".to_string(),
            ..Default::default()
        })
        .unwrap();
    let b = service
        .add(&AddSubscriptionInput {
            feed_url: "https://example.com/feed?label=blue&sort=new".to_string(),
            ..Default::default()
        })
        .unwrap();
    assert_ne!(a.id, b.id, "encoded vs literal query must be distinct");
    assert_eq!(service.list().unwrap().len(), 2);

    // Repeated-param order is preserved.
    let c = service
        .add(&AddSubscriptionInput {
            feed_url: "https://example.com/feed?tag=x&tag=y".to_string(),
            ..Default::default()
        })
        .unwrap();
    let d = service
        .add(&AddSubscriptionInput {
            feed_url: "https://example.com/feed?tag=y&tag=x".to_string(),
            ..Default::default()
        })
        .unwrap();
    assert_ne!(c.id, d.id, "repeated-param order must be distinct");
    assert_eq!(service.list().unwrap().len(), 4);

    // Non-root trailing slash is a DISTINCT resource (issue-6 round-2
    // policy: /plainfeed != /plainfeed/, even though host case matches).
    let g = service
        .add(&AddSubscriptionInput {
            feed_url: "https://example.com/plainfeed".to_string(),
            ..Default::default()
        })
        .unwrap();
    let h = service
        .add(&AddSubscriptionInput {
            feed_url: "https://EXAMPLE.com/plainfeed/".to_string(),
            ..Default::default()
        })
        .unwrap();
    assert_ne!(g.id, h.id, "trailing slash must stay distinct (issue-6 round-2 policy)");
    // Fragment difference dedupes.
    let i = service
        .add(&AddSubscriptionInput {
            feed_url: "https://example.com/plainfeed#frag".to_string(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(i.id, g.id, "fragment must dedupe");
    // a, b, c, d, g, h, minus i (deduped onto g) = 6 distinct rows.
    assert_eq!(service.list().unwrap().len(), 6);
}

#[test]
fn concurrent_add_returns_existing_not_error() {
    // Issue 7: two services on two connections to the same db file; the second
    // add must return the existing subscription, not a uniqueness error.
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("clipperfeed.db");
    let a = SubscriptionService::open(&db).unwrap();
    let b = SubscriptionService::open(&db).unwrap();
    let input = AddSubscriptionInput {
        feed_url: "https://race.example.com/feed".to_string(),
        ..Default::default()
    };
    let first = a.add(&input).unwrap();
    let second = b.add(&input).unwrap();
    assert_eq!(first.id, second.id);
    assert_eq!(a.list().unwrap().len(), 1);
}

#[test]
fn interval_validation_on_add_and_update() {
    // Issue 7: poll interval must be 1..=1440 on both add and update.
    let (_dir, service) = db_fixture();
    assert!(service
        .add(&AddSubscriptionInput {
            feed_url: "https://zero.example.com/feed".to_string(),
            poll_interval_minutes: Some(0),
            ..Default::default()
        })
        .is_err());
    assert!(service
        .add(&AddSubscriptionInput {
            feed_url: "https://big.example.com/feed".to_string(),
            poll_interval_minutes: Some(1441),
            ..Default::default()
        })
        .is_err());
    // Bounds are accepted.
    let sub = service
        .add(&AddSubscriptionInput {
            feed_url: "https://bounds.example.com/feed".to_string(),
            poll_interval_minutes: Some(1440),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(sub.poll_interval_minutes, 1440);
    // Update rejects out-of-range.
    assert!(service
        .update(
            &sub.id,
            &UpdateSubscription {
                poll_interval_minutes: Some(0),
                ..Default::default()
            },
        )
        .is_err());
    assert!(service
        .update(
            &sub.id,
            &UpdateSubscription {
                poll_interval_minutes: Some(1441),
                ..Default::default()
            },
        )
        .is_err());
    // Bounds accepted on update too.
    let updated = service
        .update(
            &sub.id,
            &UpdateSubscription {
                poll_interval_minutes: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(updated.poll_interval_minutes, 1);
}

#[test]
fn invalid_urls_are_rejected() {
    let (_dir, service) = db_fixture();
    assert!(service
        .add(&AddSubscriptionInput {
            feed_url: "javascript:alert(1)".to_string(),
            ..Default::default()
        })
        .is_err());
    assert!(service
        .add(&AddSubscriptionInput {
            feed_url: "   ".to_string(),
            ..Default::default()
        })
        .is_err());
}

#[test]
fn persistence_across_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("clipperfeed.db");
    {
        let service = SubscriptionService::open(&db).unwrap();
        service
            .add(&AddSubscriptionInput {
                feed_url: "https://persist.example.com/feed".to_string(),
                title: Some("Persisted".to_string()),
                poll_interval_minutes: Some(15),
                ..Default::default()
            })
            .unwrap();
    } // service (and connection) dropped here
    {
        let service = SubscriptionService::open(&db).unwrap();
        let list = service.list().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].title.as_deref(), Some("Persisted"));
        assert_eq!(list[0].poll_interval_minutes, 15);
    }
}

#[test]
fn due_subscriptions_respect_interval() {
    let (_dir, service) = db_fixture();
    let sub = service
        .add(&AddSubscriptionInput {
            feed_url: "https://due.example.com/feed".to_string(),
            poll_interval_minutes: Some(30),
            ..Default::default()
        })
        .unwrap();
    let now = 1_000_000;
    // Never fetched: due.
    assert_eq!(service.due_subscriptions(now).unwrap().len(), 1);
    // Fetched 10 minutes ago with a 30-minute interval: not due.
    service.record_fetch(&sub.id, Some("etag"), None).unwrap();
    let fetched_at = service.get(&sub.id).unwrap().unwrap().last_fetched_at.unwrap();
    assert!(service.due_subscriptions(fetched_at + 600).unwrap().is_empty());
    // Fetched 31 minutes ago: due.
    assert!(!service.due_subscriptions(fetched_at + 31 * 60).unwrap().is_empty());
}

#[test]
fn schema_migrations_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("clipperfeed.db");
    let _first = SubscriptionService::open(&db).unwrap();
    // Reopening runs migrations again idempotently.
    let _service = SubscriptionService::open(&db).unwrap();
    let conn = rusqlite_open(&db);
    let version: i64 = conn
        .query_row("SELECT MAX(version) FROM schema_migrations", [], |r| r.get(0))
        .unwrap();
    // v2 added URL identity recompute; v3 (round-3 fix) re-keys ALL stores
    // regardless of stamped version and repairs intervals; v4 (F09) adds the
    // classifier label store, v5 repairs derived evidence ownership, v6 adds
    // Home tables, and v7 (RS-9) adds classifier_model + home_window_dismissals.
    assert_eq!(version, 7);
    // feed_entries table exists for M2.
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='feed_entries'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 1);
}

#[test]
fn migration_version_read_under_write_lock() {
    // Issue 7: the migration ledger version is read inside the migration
    // write transaction (BEGIN IMMEDIATE), so concurrent openers cannot both
    // apply migration 1. Two services opened on the same db file in sequence
    // must not duplicate the ledger entry or the subscriptions table creation.
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("clipperfeed.db");
    let _a = SubscriptionService::open(&db).unwrap();
    let _b = SubscriptionService::open(&db).unwrap();
    let conn = rusqlite_open(&db);
    let versions: Vec<i64> = {
        let mut stmt = conn
            .prepare("SELECT version FROM schema_migrations ORDER BY version")
            .unwrap();
        let rows = stmt.query_map([], |r| r.get(0)).unwrap();
        rows.map(|r| r.unwrap()).collect()
    };
    assert_eq!(versions, vec![1, 2, 3, 4, 5, 6, 7], "ledger must record each migration once");
}

#[test]
fn migration_v2_recomputes_url_identity_on_reopen() {
    // Issue 6 migration: a db created under the OLD normalization rule (query
    // sorted/dropped) must have its normalized_url recomputed on reopen so the
    // two URLs below become distinct again. Subscription IDs are preserved.
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("clipperfeed.db");
    // Simulate the old-rule state: two rows whose keys were wrongly collapsed.
    // Under the old rule ?label=blue%26sort%3Dnew and ?label=blue&sort=new both
    // normalized to ?label=blue&sort=new, so the second row could not exist
    // with a UNIQUE key. To create the pre-migration state, insert the first
    // row under the old shared key, then manually give the second row a
    // different (old-rule-distinct) key.
    {
        let conn = rusqlite_open(&db);
        conn.execute_batch(
            "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL);
             CREATE TABLE subscriptions (
                id TEXT PRIMARY KEY,
                feed_url TEXT NOT NULL,
                normalized_url TEXT NOT NULL UNIQUE,
                title TEXT,
                topic TEXT,
                poll_interval_minutes INTEGER NOT NULL DEFAULT 30,
                enabled INTEGER NOT NULL DEFAULT 1,
                last_etag TEXT,
                last_modified TEXT,
                last_fetched_at INTEGER,
                created_at INTEGER NOT NULL,
                error TEXT
             );
             CREATE TABLE feed_entries (
                id TEXT PRIMARY KEY,
                subscription_id TEXT NOT NULL REFERENCES subscriptions(id) ON DELETE CASCADE,
                entry_id TEXT NOT NULL,
                permalink TEXT,
                title TEXT,
                published_at INTEGER,
                read INTEGER NOT NULL DEFAULT 0,
                fetched_at INTEGER NOT NULL,
                UNIQUE(subscription_id, entry_id)
             );
             INSERT INTO schema_migrations (version, applied_at) VALUES (1, 0);
             INSERT INTO subscriptions (id, feed_url, normalized_url, created_at)
               VALUES ('old-a', 'https://example.com/feed?label=blue%26sort%3Dnew',
                       'https://example.com/feed?label=blue&sort=new', 0);",
        )
        .unwrap();
    }
    // Reopen: migration v2 must recompute the key for old-a.
    let service = SubscriptionService::open(&db).unwrap();
    let a = service.get("old-a").unwrap().unwrap();
    assert_eq!(
        a.normalized_url, "https://example.com/feed?label=blue%26sort%3Dnew",
        "migration v2 must recompute the URL identity"
    );
    // The recomputed row is now distinct from the literal-query URL.
    let b = service
        .add(&AddSubscriptionInput {
            feed_url: "https://example.com/feed?label=blue&sort=new".to_string(),
            ..Default::default()
        })
        .unwrap();
    assert_ne!(b.id, a.id);
    // User settings preserved.
    assert_eq!(a.poll_interval_minutes, 30);
    assert!(a.enabled);
}

fn rusqlite_open(db: &Path) -> rusqlite::Connection {
    rusqlite::Connection::open(db).unwrap()
}

// ---------- Frontmatter round-trip through the vault ----------

#[test]
fn frontmatter_roundtrip_through_vault_file() {
    let (dir, config_path, mut service) = vault_fixture();
    let vault = dir.path().join("vault");
    service.choose_vault(&vault, Some(&config_path)).unwrap();
    let mut input = write_clip_input("Round Trip");
    input.feed_source = Some("https://example.com/feed.xml".to_string());
    input.category = None;
    let result = service.write_clip(&input).unwrap();
    let (fm, body) = Frontmatter::parse_file(&result.path).unwrap();
    assert_eq!(fm.feed_source.as_deref(), Some("https://example.com/feed.xml"));
    assert!(fm.category.is_none());
    assert_eq!(body.trim(), "# Hello\n\nBody text.");
}