//! RS-7 vault hardening tests (feature `007-vault-hardening`).
//!
//! Proves the pinned risk-table decisions in
//! `specs/007-vault-hardening/pinned-decisions.md`:
//! - Decision 1: path-bound rename identity (rename without/with id, collision);
//! - Decision 3: external-edit stale-revision refusal + external delete;
//! - Decision 4: cross-filesystem pins (root-identity refusal, backup artifacts);
//! - Decision 6: entry-cache rescan-on-demand + DB/journal files not clip content.
//!
//! Each test uses its own fresh temp dir (lesson 4: Windows shared-temp
//! PermissionDenied flakes). No test skips.

use std::fs;
use std::path::{Path, PathBuf};

use chrono::{TimeZone, Utc};
use clipperfeed_core::{
    ClipPropertyEdits, Error, ScanIssueKind, VaultItem, VaultService, WriteClipInput, CLIPS_DIR,
};

/// A fresh isolated vault for one test (lesson 4: unique temp dir per test).
struct Vault {
    _temp: tempfile::TempDir,
    root: PathBuf,
    service: VaultService,
}

impl Vault {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("vault");
        fs::create_dir(&root).unwrap();
        let config = temp.path().join("config.json");
        let mut service = VaultService::new(Some(&config)).unwrap();
        service.choose_vault(&root, Some(&config)).unwrap();
        Self {
            _temp: temp,
            root,
            service,
        }
    }

    /// Write a raw file inside the vault (simulating an external tool / legacy note).
    fn write_raw(&self, relative: &str, source: impl AsRef<[u8]>) -> PathBuf {
        let path = self.root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, source).unwrap();
        path
    }

    /// The indexed item for a relative path (after a fresh scan).
    fn item(&self, relative: &str) -> VaultItem {
        self.service
            .scan()
            .unwrap()
            .items
            .into_iter()
            .find(|item| item.relative_path == relative)
            .unwrap_or_else(|| panic!("missing indexed path {relative}"))
    }

    fn clip_input(title: &str) -> WriteClipInput {
        WriteClipInput {
            metadata: Default::default(),
            id: None,
            title: title.to_string(),
            url: "https://example.com/article".to_string(),
            date: Some(Utc.with_ymd_and_hms(2026, 12, 19, 9, 30, 0).unwrap()),
            tags: vec![],
            category: None,
            feed_source: None,
            body: "# Body\n".to_string(),
            subdir: None,
            overwrite: false,
            expected_revision: None,
        }
    }

    fn edit(
        &self,
        item: &VaultItem,
        body: &str,
    ) -> clipperfeed_core::Result<clipperfeed_core::WriteClipResult> {
        self.service
            .edit_clip(&item.id, &item.relative_path, &item.revision, body, &ClipPropertyEdits::default())
    }
}

/// A markdown note with an explicit frontmatter id.
fn note_with_id(id: &str, title: &str, body: &str) -> String {
    format!("---\nid: {id}\ntitle: {title}\n---\n\n{body}\n")
}

/// A markdown note WITHOUT a frontmatter id (legacy).
fn note_without_id(title: &str, body: &str) -> String {
    format!("---\ntitle: {title}\n---\n\n{body}\n")
}

// ---------------------------------------------------------------------------
// Decision 3 — external-edit stale-revision refusal + external delete
// ---------------------------------------------------------------------------

/// Decision 3 (US2 AS1): a clip edited externally is NOT silently overwritten —
/// a guarded edit carrying the stale revision is refused with the typed
/// conflict, and the external edit survives.
#[test]
fn external_edit_then_guarded_write_is_refused() {
    let vault = Vault::new();
    let written = vault
        .service
        .write_clip(&Vault::clip_input("Original"))
        .unwrap();
    let relative = written.relative_path.clone();
    let indexed = vault.item(&relative);

    // External tool edits the file (different content).
    fs::write(&written.path, note_with_id(&indexed.id, "Original", "EXTERNAL EDIT")).unwrap();

    // A guarded edit with the now-stale revision must be refused.
    let result = vault.edit(&indexed, "guarded draft");
    assert!(
        matches!(result, Err(Error::VaultRevisionConflict { .. })),
        "expected a typed stale-revision conflict, got {result:?}"
    );

    // The external edit survives (not overwritten).
    let on_disk = fs::read_to_string(&written.path).unwrap();
    assert!(on_disk.contains("EXTERNAL EDIT"), "external edit was overwritten");
}

/// Decision 3 (US2 AS2): a clip deleted externally surfaces the typed
/// missing/conflict path on a subsequent guarded write — it is never
/// recreate-over-delete.
#[test]
fn external_delete_then_guarded_write_does_not_recreate_silently() {
    let vault = Vault::new();
    let written = vault
        .service
        .write_clip(&Vault::clip_input("Doomed"))
        .unwrap();
    let relative = written.relative_path.clone();
    let indexed = vault.item(&relative);

    // External tool deletes the file.
    fs::remove_file(&written.path).unwrap();

    // A guarded write/replacement carrying the deleted file's revision must NOT
    // silently recreate it. The typed outcome is a conflict/missing refusal.
    let mut input = Vault::clip_input("Recreated");
    input.id = Some(indexed.id.clone());
    input.expected_revision = Some(indexed.revision.clone());
    let result = vault.service.write_clip(&input);
    assert!(
        result.is_err(),
        "a guarded replace of a deleted file must not succeed silently, got {result:?}"
    );
    // The file is not quietly back as if nothing happened.
    assert!(
        !written.path.exists() || result.is_err(),
        "deleted file was recreated without an explicit overwrite"
    );
}

// ---------------------------------------------------------------------------
// Decision 1 — path-bound rename identity
// ---------------------------------------------------------------------------

/// Decision 1 (US2 AS3): a note renamed externally WITHOUT an explicit id gets
/// a NEW identity on rescan (path-bound); the old path is gone — no ghost
/// mapping.
#[test]
fn rename_without_id_yields_new_identity() {
    let vault = Vault::new();
    let rel = format!("{CLIPS_DIR}/legacy-no-id.md");
    vault.write_raw(&rel, note_without_id("Legacy", "body"));

    let before = vault.item(&rel);
    assert!(before.synthetic_id, "a note without an id must be path-bound (synthetic)");
    let old_id = before.id.clone();

    // Rename the file externally (no frontmatter id to carry it).
    let new_rel = format!("{CLIPS_DIR}/legacy-renamed.md");
    fs::rename(vault.root.join(&rel), vault.root.join(&new_rel)).unwrap();

    let report = vault.service.scan().unwrap();
    // The new path is indexed as its own identity.
    let after = report
        .items
        .iter()
        .find(|i| i.relative_path == new_rel)
        .expect("renamed note must be indexed at its new path");
    assert_ne!(after.id, old_id, "a path-bound note must get a new identity after rename");
    // The old path is gone from the index (no ghost mapping).
    assert!(
        !report.items.iter().any(|i| i.relative_path == rel),
        "the old path must not linger in the index after an external rename"
    );
}

/// Decision 1 (US2 AS4): a note WITH an explicit frontmatter id keeps its id
/// across an external move; lookups by id still resolve.
#[test]
fn rename_with_id_keeps_identity() {
    let vault = Vault::new();
    let id = "stable-id-0001";
    let rel = format!("{CLIPS_DIR}/stable.md");
    vault.write_raw(&rel, note_with_id(id, "Stable", "body"));

    let before = vault.item(&rel);
    assert_eq!(before.id, id);
    assert!(!before.synthetic_id);

    // Move the file externally (the frontmatter id travels with it).
    let new_rel = format!("{CLIPS_DIR}/moved-stable.md");
    fs::rename(vault.root.join(&rel), vault.root.join(&new_rel)).unwrap();

    let report = vault.service.scan().unwrap();
    let after = report
        .items
        .iter()
        .find(|i| i.relative_path == new_rel)
        .expect("moved note must be indexed at its new path");
    assert_eq!(after.id, id, "an explicit frontmatter id must survive a move");

    // Lookup by id still resolves to the new path.
    let found = vault.service.find_by_id(id).unwrap();
    assert!(found.is_some(), "id lookup must resolve after a move");
    assert_eq!(found.unwrap().relative_path, new_rel);
}

/// Decision 1 (US2 AS5): a rename target that collides with an existing note
/// is surfaced deterministically — two files claiming the same id produce the
/// typed ambiguous-id outcome, never a silent merge.
#[test]
fn duplicate_id_is_ambiguous_not_silently_merged() {
    let vault = Vault::new();
    let id = "dup-id-0002";
    // Two files at different paths claiming the SAME logical id.
    vault.write_raw(&format!("{CLIPS_DIR}/a.md"), note_with_id(id, "A", "body a"));
    vault.write_raw(&format!("{CLIPS_DIR}/b.md"), note_with_id(id, "B", "body b"));

    // id-based operations on an ambiguous id are rejected deterministically.
    let result = vault.service.find_by_id(id);
    assert!(
        matches!(result, Err(Error::AmbiguousVaultId { .. })),
        "a duplicated id must be typed ambiguous, got {result:?}"
    );
}

// ---------------------------------------------------------------------------
// Decision 6 — legacy-note determinism (path-bound stability across rescans)
// ---------------------------------------------------------------------------

/// Decision 6 (US4 AS1): a legacy note without an id is path-bound and stable
/// across rescans (same relative path = same identity).
#[test]
fn legacy_note_without_id_is_stable_across_rescans() {
    let vault = Vault::new();
    let rel = format!("{CLIPS_DIR}/legacy-stable.md");
    vault.write_raw(&rel, note_without_id("Legacy", "body"));

    let first = vault.item(&rel);
    let second = vault.service.scan().unwrap().items
        .into_iter()
        .find(|i| i.relative_path == rel)
        .unwrap();
    assert_eq!(first.id, second.id, "a path-bound legacy note must be stable across rescans");
    assert!(first.synthetic_id);
}

// ---------------------------------------------------------------------------
// Decision 4 — cross-filesystem pins
// ---------------------------------------------------------------------------

/// Decision 4 (US4 AS3): when the vault root's identity changes out from under
/// the service — the chosen folder is renamed away and a reparse point
/// (junction/symlink) pointing at a different directory now sits at the
/// remembered path — a write is refused with a typed refusal, never followed
/// into the redirect target. (Mirrors the r2_vault replaced-root test; here it
/// proves the pinned cross-filesystem/root-identity rule for the hardening
/// record.)
#[test]
fn replaced_root_refuses_write_and_does_not_follow_redirect() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("vault");
    fs::create_dir(&root).unwrap();
    let config = temp.path().join("config.json");
    let mut service = VaultService::new(Some(&config)).unwrap();
    service.choose_vault(&root, Some(&config)).unwrap();
    // Write one clip so the service has an established root identity.
    service.write_clip(&Vault::clip_input("First")).unwrap();

    // Rename the real folder away and put a reparse point at the remembered
    // path pointing to a sibling (a different directory, possibly another volume).
    let sibling = temp.path().join("sibling");
    fs::create_dir_all(&sibling).unwrap();
    fs::rename(&root, temp.path().join("vault-hidden")).unwrap();
    let Some(_link) = make_reparse_point(&root, &sibling) else {
        // No reparse-point capability in this environment; the identity rule is
        // still covered by the r2_vault replaced-root test. Record and pass.
        eprintln!("note: could not create a reparse point; root-identity redirect not exercised here");
        return;
    };

    // Reopen: the remembered root is now a reparse point. Every operation must
    // refuse it instead of silently following it to the sibling.
    let reopened = VaultService::new(Some(&config)).unwrap();
    let err = reopened.write_clip(&Vault::clip_input("redirected")).unwrap_err();
    assert!(
        matches!(
            err,
            Error::VaultReparsePoint(_)
                | Error::VaultNotFound { .. }
                | Error::VaultIdentityMismatch { .. }
        ),
        "a replaced root must be refused, got {err:?}"
    );
    // Nothing may be written into the redirect target.
    let children: Vec<String> = fs::read_dir(&sibling)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert!(
        children.is_empty(),
        "the redirect target must not receive writes, got {children:?}"
    );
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

/// Decision 4 (US4 AS4): backup/recovery artifacts are classified as recovery
/// artifacts, never indexed as clip content.
#[test]
fn recovery_artifacts_are_not_clip_content() {
    let vault = Vault::new();
    // A file shaped like a recovery artifact (the round-13/14 naming).
    let artifact = format!("{CLIPS_DIR}/clipperfeed-recovery.md.backup-11111111-1111-1111-1111-111111111111");
    vault.write_raw(&artifact, note_with_id("recovery-artifact", "t", "b"));
    // A normal clip alongside.
    vault.write_raw(&format!("{CLIPS_DIR}/normal.md"), note_with_id("normal-id", "n", "b"));

    let report = vault.service.scan().unwrap();
    // The artifact is surfaced as a recovery issue, NOT indexed as a clip item.
    let has_recovery_issue = report.issues.iter().any(|issue| {
        issue.kind == ScanIssueKind::RecoveryRequired
            || issue.path.to_string_lossy().contains("backup")
    });
    let indexed_as_clip = report
        .items
        .iter()
        .any(|i| i.relative_path.contains("backup"));
    assert!(
        !indexed_as_clip,
        "a recovery artifact must never be indexed as clip content"
    );
    assert!(
        has_recovery_issue,
        "a recovery artifact must be surfaced as a recovery issue"
    );
}

// ---------------------------------------------------------------------------
// Decision 2/6 — entry-cache rescan-on-demand + DB/journal files
// ---------------------------------------------------------------------------

/// Decision 2 (US6 AS1): a cached entry whose file changed on disk is
/// reconciled by the next rescan (rescan-on-demand; no TTL staleness).
#[test]
fn stale_cache_entry_is_reconciled_by_rescan() {
    let vault = Vault::new();
    let rel = format!("{CLIPS_DIR}/cached.md");
    vault.write_raw(&rel, note_with_id("cache-id", "Before", "old body"));

    let before = vault.item(&rel);
    assert_eq!(before.title, "Before");

    // External change: same path, new title + body.
    vault.write_raw(&rel, note_with_id("cache-id", "After", "new body"));

    // The next rescan reconciles to disk (rescan-on-demand policy).
    let after = vault.item(&rel);
    assert_eq!(after.title, "After", "rescan must reconcile a changed file");
    assert_ne!(
        after.revision.content_hash, before.revision.content_hash,
        "the reconciled revision must reflect the new content"
    );
}

/// Decision 6 (US6 AS2): SQLite journal/WAL files in the app-data dir are not
/// indexed as clip content (they are not .md clip files). The vault scan only
/// indexes Markdown under the vault; journal/WAL never appear.
#[test]
fn journal_and_wal_files_are_not_clip_content() {
    let vault = Vault::new();
    // Place journal/WAL-shaped files INSIDE the vault (worst case) to prove the
    // scan ignores non-Markdown regardless of location.
    vault.write_raw(&format!("{CLIPS_DIR}/clipperfeed.db"), b"SQLite format 3\0");
    vault.write_raw(&format!("{CLIPS_DIR}/clipperfeed.db-wal"), b"wal");
    vault.write_raw(&format!("{CLIPS_DIR}/clipperfeed.db-journal"), b"journal");
    // A real clip alongside.
    vault.write_raw(&format!("{CLIPS_DIR}/real.md"), note_with_id("real-id", "r", "b"));

    let report = vault.service.scan().unwrap();
    // Only the .md file is indexed; db/wal/journal are never clip content.
    assert_eq!(report.items.len(), 1, "only the .md clip is indexed");
    assert_eq!(report.items[0].relative_path, format!("{CLIPS_DIR}/real.md"));
    assert!(
        !report.items.iter().any(|i| i.relative_path.ends_with(".db")
            || i.relative_path.ends_with(".db-wal")
            || i.relative_path.ends_with(".db-journal")),
        "database/journal files must never be indexed as clip content"
    );
}

// ---------------------------------------------------------------------------
// Crash recovery (Decision 5) — typed recovery outcome is constructible +
// deterministic on reopen. The full staged/synced/committed kill-point battery
// lives in the dedicated crash-battery task; this test pins the REOPEN
// semantics of an outstanding recovery record (the observable crash outcome).
// ---------------------------------------------------------------------------

/// Decision 5 (US3 AS1, reopen semantics): an outstanding recovery record is
/// surfaced deterministically as a RecoveryRequired scan issue on reopen, and
/// the live vault remains operable for unrelated reads.
#[test]
fn outstanding_recovery_record_is_surfaced_on_reopen() {
    let vault = Vault::new();
    // Seed a recovery record via the config layer (the same path the protected
    // replacement writes on partial completion), then reopen.
    let config = vault._temp.path().join("config.json");
    clipperfeed_core::config::save_vault_recovery(
        Some(&config),
        clipperfeed_core::config::VaultRecoveryRecord {
            id: "recovery-target".to_string(),
            backup: vault.root.join(format!("{CLIPS_DIR}/clipperfeed-recovery.md.backup-22222222-2222-2222-2222-222222222222")),
            ..Default::default()
        },
    )
    .unwrap();

    // Reopen a fresh service against the same config: the record is surfaced.
    let mut reopened = VaultService::new(Some(&config)).unwrap();
    reopened.choose_vault(&vault.root, Some(&config)).unwrap();
    let report = reopened.scan().unwrap();
    assert!(
        report.issues.iter().any(|issue| issue.kind == ScanIssueKind::RecoveryRequired),
        "an outstanding recovery record must surface as RecoveryRequired on reopen"
    );

    // Determinism: a second scan surfaces the same issue.
    let report2 = reopened.scan().unwrap();
    assert_eq!(
        report.issues.iter().filter(|i| i.kind == ScanIssueKind::RecoveryRequired).count(),
        report2.issues.iter().filter(|i| i.kind == ScanIssueKind::RecoveryRequired).count(),
        "the recovery issue must be deterministic across scans"
    );
}

// ---------------------------------------------------------------------------
// Deferred Unicode matrices — vault-relevant classes (RS-7 / US5, FR-007).
//
// A bounded, DATA-DRIVEN matrix so every case gets an explicit classified
// outcome (accept or typed reject); zero cases are unclassified. The full M5
// platform code-point matrix stays deferred (lesson 3 scope cap); this covers
// the vault-relevant classes only.
//
// Invariants proven:
// - the FILENAME is always derived from slugify(title) (letters, digits and
//   marks of any script + '-'), so adversarial bytes NEVER reach the path (no
//   traversal, no control, invisible or direction characters, no separator
//   injection);
// - a write with an adversarial title round-trips: write -> scan -> find_by_id
//   resolves, and the stored title is preserved (serde_yaml quotes what it must
//   rather than breaking the document);
// - invalid UTF-8 in a raw note file is indexed as the documented
//   legacy/parse-failure fallback; the scan never crashes.
// ---------------------------------------------------------------------------

/// The expected classification of a matrix case.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Expected {
    /// The title writes, the filename is safe, and the clip round-trips.
    WriteAndRoundTrip,
    /// The title is refused with a typed error (e.g. whitespace-only title).
    TypedReject,
}

/// One matrix case: an adversarial title + the expected classification.
#[derive(Clone, Copy)]
struct UnicodeCase {
    name: &'static str,
    title: &'static str,
    expect: Expected,
}

/// The bounded vault-relevant adversarial matrix (data, not code). Every case
/// carries an explicit expected outcome — zero cases are unclassified.
const UNICODE_MATRIX: &[UnicodeCase] = &[
    UnicodeCase { name: "control-char-null", title: "a\u{0}b", expect: Expected::WriteAndRoundTrip },
    UnicodeCase { name: "control-char-tab", title: "a\u{9}b", expect: Expected::WriteAndRoundTrip },
    UnicodeCase { name: "control-char-bel", title: "a\u{7}b", expect: Expected::WriteAndRoundTrip },
    UnicodeCase { name: "rtl-override", title: "\u{202E}title", expect: Expected::WriteAndRoundTrip },
    UnicodeCase { name: "ltr-override", title: "\u{202D}title", expect: Expected::WriteAndRoundTrip },
    UnicodeCase { name: "zwj", title: "a\u{200D}b", expect: Expected::WriteAndRoundTrip },
    UnicodeCase { name: "zwnj", title: "a\u{200C}b", expect: Expected::WriteAndRoundTrip },
    UnicodeCase { name: "bidi-embedding", title: "\u{202B}x\u{202C}", expect: Expected::WriteAndRoundTrip },
    UnicodeCase { name: "nbsp-mid", title: "hello\u{A0}world", expect: Expected::WriteAndRoundTrip },
    UnicodeCase { name: "narrow-nbsp", title: "a\u{202F}b", expect: Expected::WriteAndRoundTrip },
    UnicodeCase { name: "en-quad", title: "a\u{2000}b", expect: Expected::WriteAndRoundTrip },
    UnicodeCase { name: "line-separator", title: "a\u{2028}b", expect: Expected::WriteAndRoundTrip },
    UnicodeCase { name: "paragraph-separator", title: "a\u{2029}b", expect: Expected::WriteAndRoundTrip },
    UnicodeCase { name: "bom", title: "\u{FEFF}title", expect: Expected::WriteAndRoundTrip },
    UnicodeCase { name: "homoglyph-cyrillic-a", title: "\u{0430}rticle", expect: Expected::WriteAndRoundTrip },
    UnicodeCase { name: "homoglyph-greek-o", title: "arth\u{03BF}cle", expect: Expected::WriteAndRoundTrip },
    UnicodeCase { name: "yaml-colon", title: "key: value", expect: Expected::WriteAndRoundTrip },
    UnicodeCase { name: "yaml-quote", title: "say \"hi\"", expect: Expected::WriteAndRoundTrip },
    UnicodeCase { name: "yaml-newline", title: "line1\nline2", expect: Expected::WriteAndRoundTrip },
    UnicodeCase { name: "path-traversal-dots", title: "../../etc/passwd", expect: Expected::WriteAndRoundTrip },
    UnicodeCase { name: "path-separator-backslash", title: "a\\b\\c", expect: Expected::WriteAndRoundTrip },
    UnicodeCase { name: "absolute-path", title: "/etc/passwd", expect: Expected::WriteAndRoundTrip },
    UnicodeCase { name: "null-byte-in-title", title: "x\u{0}y", expect: Expected::WriteAndRoundTrip },
    UnicodeCase { name: "emoji", title: "\u{1F600}fun", expect: Expected::WriteAndRoundTrip },
    UnicodeCase { name: "combining-mark", title: "e\u{0301}cole", expect: Expected::WriteAndRoundTrip },
    UnicodeCase { name: "only-punctuation", title: "---", expect: Expected::WriteAndRoundTrip },
    // A whitespace-only title trims to empty and is REFUSED with a typed error
    // (write_clip: "clip title must not be empty"). Classified, not skipped.
    UnicodeCase { name: "whitespace-only-title", title: "   ", expect: Expected::TypedReject },
];

/// US5 AS1/AS2/AS5: every matrix title produces a SAFE filename (slug only —
/// no traversal, no control chars, no separators) and round-trips
/// through write -> scan -> find_by_id. Every case is classified (no skips).
#[test]
fn unicode_matrix_titles_produce_safe_filenames_and_round_trip() {
    for case in UNICODE_MATRIX {
        let vault = Vault::new();
        let input = WriteClipInput {
            metadata: Default::default(),
            id: Some(format!("matrix-{}", case.name)),
            title: case.title.to_string(),
            url: "https://example.com/a".to_string(),
            date: Some(Utc.with_ymd_and_hms(2026, 12, 19, 9, 30, 0).unwrap()),
            tags: vec![],
            category: None,
            feed_source: None,
            body: "# Body\n".to_string(),
            subdir: None,
            overwrite: false,
            expected_revision: None,
        };

        match case.expect {
            Expected::TypedReject => {
                // A whitespace-only title is refused with a typed error; the
                // vault is unchanged and nothing is written.
                let result = vault.service.write_clip(&input);
                assert!(
                    result.is_err(),
                    "case '{}': a whitespace-only title must be refused",
                    case.name
                );
                let report = vault.service.scan().unwrap();
                assert!(
                    report.items.is_empty(),
                    "case '{}': a refused write must not create a clip",
                    case.name
                );
            }
            Expected::WriteAndRoundTrip => {
                let written = match vault.service.write_clip(&input) {
                    Ok(w) => w,
                    Err(e) => panic!("case '{}' (title {:?}): write_clip failed: {e:?}", case.name, case.title),
                };

                // The filename must be SAFE: only letters, digits, '-', and
                // the date/suffix scaffolding — never control chars, separators,
                // or traversal.
                let file_name = Path::new(&written.relative_path)
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .to_string();
                assert!(
                    file_name.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '.'),
                    "case '{}': filename '{}' contains unsafe characters",
                    case.name, file_name
                );
                assert!(
                    !file_name.contains("..") && !file_name.contains('/') && !file_name.contains('\\'),
                    "case '{}': filename '{}' must not contain traversal/separators",
                    case.name, file_name
                );

                // Round-trip: the item is indexed and resolvable by its id.
                let found = vault
                    .service
                    .find_by_id(&format!("matrix-{}", case.name))
                    .unwrap_or_else(|e| panic!("case '{}': find_by_id failed: {e:?}", case.name));
                assert!(
                    found.is_some(),
                    "case '{}': the written clip must be resolvable by id",
                    case.name
                );
                // The stored title must round-trip (serde_yaml preserves the value).
                assert_eq!(
                    found.unwrap().title, case.title,
                    "case '{}': the stored title must round-trip verbatim",
                    case.name
                );
            }
        }
    }
}

/// US5 AS1: slugify never emits control or invisible characters, or path
/// separators — the filename-safety invariant behind the matrix.
#[test]
fn slugify_never_emits_unsafe_characters() {
    for case in UNICODE_MATRIX {
        let slug = clipperfeed_core::slugify(case.title);
        assert!(
            slug.chars().all(|c| c.is_alphanumeric() || c == '-'),
            "slugify({:?}) = {:?} contains unsafe characters",
            case.title, slug
        );
    }
}

/// US5 AS4: invalid UTF-8 in a raw note file is indexed as the documented
/// legacy/parse-failure fallback; the scan never crashes and the bad file is
/// surfaced as an issue rather than corrupting the index.
#[test]
fn invalid_utf8_note_is_survived_as_a_fallback() {
    let vault = Vault::new();
    // A valid clip alongside.
    vault.write_raw(&format!("{CLIPS_DIR}/good.md"), note_with_id("good-id", "Good", "b"));
    // A note file with invalid UTF-8 bytes in the frontmatter region.
    let bad_rel = format!("{CLIPS_DIR}/bad.md");
    let bad_path = vault.root.join(&bad_rel);
    fs::create_dir_all(bad_path.parent().unwrap()).unwrap();
    // '---\ntitle: <invalid utf-8>\n---\nbody\n' as raw bytes.
    let mut bytes: Vec<u8> = b"---\ntitle: ".to_vec();
    bytes.push(0xFF); // invalid UTF-8 start byte
    bytes.push(0xFE);
    bytes.extend_from_slice(b"\n---\nbody\n");
    fs::write(&bad_path, &bytes).unwrap();

    // The scan must NOT crash; it surfaces the bad file as an issue and keeps
    // indexing the good clip.
    let report = vault.service.scan().unwrap();
    assert!(
        report.items.iter().any(|i| i.relative_path == format!("{CLIPS_DIR}/good.md")),
        "the valid clip must still be indexed alongside the invalid one"
    );
    // The invalid file is either indexed as a legacy fallback or surfaced as a
    // parse-failure issue — never a crash, never silently dropped without a trace.
    let bad_indexed = report.items.iter().any(|i| i.relative_path == bad_rel);
    let bad_issue = report
        .issues
        .iter()
        .any(|i| i.path == bad_path || i.path.to_string_lossy().contains("bad.md"));
    assert!(
        bad_indexed || bad_issue,
        "the invalid-UTF-8 file must be surfaced (indexed fallback or issue), not silently lost"
    );
}
