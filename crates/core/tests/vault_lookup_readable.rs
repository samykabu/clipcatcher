//! A note the app cannot read harms only itself.
//!
//! One note that is not UTF-8, cannot be opened or has broken frontmatter
//! used to make every lookup by id uncertain, so no clip opened. Opening a
//! clip and changing the one file that claims it must keep working, in a
//! plain and in an encrypted vault. Creating a clip with a given id, two
//! claimants and recovery artifacts keep the strict answer.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clipperfeed_core::{
    storage, ClipPropertyEdits, Error, ScanIssueKind, VaultItem, VaultService, WriteClipInput,
    WriteClipResult,
};

struct Made {
    _temp: tempfile::TempDir,
    root: PathBuf,
    service: VaultService,
}

fn made(encrypted: bool) -> Made {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("vault");
    fs::create_dir(&root).unwrap();
    let config = temp.path().join("config.json");
    let mut service = VaultService::new(Some(&config)).unwrap();
    service.choose_vault(&root, Some(&config)).unwrap();
    let root = service.vault_path().unwrap().to_path_buf();
    if encrypted {
        let id = service.portable_id().unwrap().parse().unwrap();
        let key = Arc::new(vault_crypto::Vault::generate(id).unwrap());
        fs::write(root.join(".clipperfeed/vault.json"), key.info().json()).unwrap();
        storage::bind(&root, &temp.path().join("vault.db"), Some(key));
    }
    Made {
        _temp: temp,
        root,
        service,
    }
}

fn clip(vault: &Made, title: &str) -> WriteClipResult {
    vault
        .service
        .write_clip(&WriteClipInput {
            title: title.into(),
            url: "https://example.com/a".into(),
            body: "text".into(),
            ..Default::default()
        })
        .unwrap()
}

fn utf16(text: &str) -> Vec<u8> {
    let mut bytes = vec![0xFF, 0xFE];
    bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    bytes
}

/// What another program leaves in a vault. Each is a note of the user's own.
fn trouble(kind: ScanIssueKind) -> (&'static str, Vec<u8>) {
    match kind {
        ScanIssueKind::ReadFailed => (
            "Notes/from-notepad.md",
            utf16("---\ntitle: Shopping\n---\nMilk\n"),
        ),
        ScanIssueKind::FrontmatterParseFailed => (
            "Templates/daily.md",
            b"---\ntitle: {{title}}\ndate: <% tp.date.now() %>\ntags: [daily\n---\n# {{title}}\n"
                .to_vec(),
        ),
        _ => unreachable!(),
    }
}

fn put(vault: &Made, relative: &str, bytes: &[u8]) -> PathBuf {
    let path = vault.root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, bytes).unwrap();
    path
}

/// Holds a file so that no other program can open it.
#[cfg(windows)]
fn held(path: &Path) -> fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(path)
        .unwrap()
}

fn issue_at(vault: &Made, path: &Path) -> Option<ScanIssueKind> {
    vault
        .service
        .scan()
        .unwrap()
        .issues
        .into_iter()
        .find(|issue| issue.path == path)
        .map(|issue| issue.kind)
}

fn uncertain<T: std::fmt::Debug>(result: clipperfeed_core::Result<T>) {
    assert!(
        matches!(result, Err(Error::VaultLookupUncertain { .. })),
        "{result:?}"
    );
}

fn item(vault: &Made, id: &str) -> VaultItem {
    vault
        .service
        .find_by_id_readable(id)
        .unwrap()
        .expect("the clip is found")
}

/// Open, edit, rename, move and delete the one readable clip.
fn clip_stays_usable(vault: &Made, saved: &WriteClipResult) {
    let found = item(vault, &saved.id);
    assert_eq!(found.relative_path, saved.relative_path);
    assert_eq!(found.revision, saved.revision);

    let edited = vault
        .service
        .edit_clip(
            &saved.id,
            &saved.relative_path,
            &saved.revision,
            "changed",
            &ClipPropertyEdits::default(),
        )
        .unwrap();
    let stored = fs::read(&edited.path).unwrap();
    let plain = storage::decode(&edited.path, &stored).unwrap();
    assert!(String::from_utf8(plain).unwrap().ends_with("changed"));

    let renamed = vault
        .service
        .rename_saved_clip(&saved.id, "", "Another name", &edited.revision)
        .unwrap();
    assert_ne!(renamed.relative_path, saved.relative_path);
    let moved = vault.service.move_clip(&saved.id, "Archive").unwrap();
    assert!(
        moved.relative_path.starts_with("clips/Archive/"),
        "{}",
        moved.relative_path
    );
    let found = item(vault, &saved.id);
    assert_eq!(found.relative_path, moved.relative_path);

    let removed = vault
        .service
        .remove_clip(&saved.id, Some(&found.revision), |_| Ok(()))
        .unwrap();
    assert_eq!(removed.relative_path, moved.relative_path);
    assert!(!vault.root.join(&moved.relative_path).exists());
}

/// Decisions that a hidden claimant would make wrong stay refused.
fn strict_answers_stay(vault: &Made, saved: &WriteClipResult) {
    uncertain(vault.service.find_by_id(&saved.id));
    uncertain(vault.service.find_by_id("nobody"));
    // Nothing readable claims it, but the note that cannot be read may.
    uncertain(vault.service.find_by_id_readable("nobody"));
    let given = WriteClipInput {
        id: Some("given-id".into()),
        title: "Given".into(),
        url: "https://example.com/given".into(),
        body: "text".into(),
        ..Default::default()
    };
    uncertain(vault.service.write_clip(&given));
    let reuse = WriteClipInput {
        id: Some(saved.id.clone()),
        overwrite: true,
        expected_revision: Some(saved.revision.clone()),
        ..given
    };
    uncertain(vault.service.write_clip(&reuse));
    // The caller's path is out of date: the file it means may be the unreadable one.
    uncertain(vault.service.edit_clip(
        &saved.id,
        "clips/somewhere-else.md",
        &saved.revision,
        "changed",
        &ClipPropertyEdits::default(),
    ));
}

fn one_unreadable_note_harms_only_itself(encrypted: bool, kind: ScanIssueKind) {
    let (relative, bytes) = trouble(kind);
    let vault = made(encrypted);
    let saved = clip(&vault, "Kept clip");
    let path = put(&vault, relative, &bytes);
    // The note is reported, not dropped.
    assert_eq!(issue_at(&vault, &path), Some(kind), "{relative}");
    strict_answers_stay(&vault, &saved);
    clip_stays_usable(&vault, &saved);
    assert_eq!(fs::read(&path).unwrap(), bytes, "{relative} was changed");
}

#[test]
fn plain_vault_one_unreadable_note_harms_only_itself() {
    one_unreadable_note_harms_only_itself(false, ScanIssueKind::ReadFailed);
}

#[test]
fn encrypted_vault_one_unreadable_note_harms_only_itself() {
    one_unreadable_note_harms_only_itself(true, ScanIssueKind::ReadFailed);
}

#[test]
fn plain_vault_broken_template_harms_only_itself() {
    one_unreadable_note_harms_only_itself(false, ScanIssueKind::FrontmatterParseFailed);
}

#[test]
fn encrypted_vault_broken_template_harms_only_itself() {
    one_unreadable_note_harms_only_itself(true, ScanIssueKind::FrontmatterParseFailed);
}

#[cfg(windows)]
fn a_note_held_by_another_program_harms_only_itself(encrypted: bool) {
    let vault = made(encrypted);
    let saved = clip(&vault, "Kept clip");
    let path = put(
        &vault,
        "Notes/open-in-word.md",
        b"---\nid: other\n---\nbody\n",
    );
    let lock = held(&path);
    assert_eq!(issue_at(&vault, &path), Some(ScanIssueKind::ReadFailed));
    strict_answers_stay(&vault, &saved);
    clip_stays_usable(&vault, &saved);
    drop(lock);
    assert_eq!(fs::read(&path).unwrap(), b"---\nid: other\n---\nbody\n");
}

#[cfg(windows)]
#[test]
fn plain_vault_a_note_held_by_another_program_harms_only_itself() {
    a_note_held_by_another_program_harms_only_itself(false);
}

#[cfg(windows)]
#[test]
fn encrypted_vault_a_note_held_by_another_program_harms_only_itself() {
    a_note_held_by_another_program_harms_only_itself(true);
}

#[test]
fn two_readable_claimants_stay_a_conflict() {
    let vault = made(false);
    let first = put(
        &vault,
        "clips/first.md",
        b"---\nid: twice\ntitle: First\n---\nbody\n",
    );
    put(
        &vault,
        "clips/second.md",
        b"---\nid: twice\ntitle: Second\n---\nbody\n",
    );
    put(&vault, "Notes/from-notepad.md", &utf16("text"));
    let ambiguous = |result: clipperfeed_core::Result<()>| {
        assert!(
            matches!(result, Err(Error::AmbiguousVaultId { .. })),
            "{result:?}"
        );
    };
    ambiguous(vault.service.find_by_id_readable("twice").map(drop));
    let revision = clipperfeed_core::VaultRevision::of_path(&first).unwrap();
    ambiguous(
        vault
            .service
            .edit_clip(
                "twice",
                "clips/first.md",
                &revision,
                "changed",
                &ClipPropertyEdits::default(),
            )
            .map(drop),
    );
    ambiguous(vault.service.move_clip("twice", "Archive").map(drop));
    ambiguous(
        vault
            .service
            .remove_clip("twice", None, |_| Ok(()))
            .map(drop),
    );
    assert!(first.exists());
}

#[test]
fn recovery_artifacts_still_block_reading_and_writing() {
    for encrypted in [false, true] {
        let vault = made(encrypted);
        let saved = clip(&vault, "Kept clip");
        put(&vault, "Notes/from-notepad.md", &utf16("text"));
        let name = Path::new(&saved.relative_path)
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        let artifact = put(
            &vault,
            &format!("clips/clipperfeed-{name}.backup-01234567-89ab-cdef-0123-456789abcdef"),
            b"---\nid: other\n---\nolder bytes\n",
        );
        uncertain(vault.service.find_by_id_readable(&saved.id));
        uncertain(vault.service.edit_clip(
            &saved.id,
            &saved.relative_path,
            &saved.revision,
            "changed",
            &ClipPropertyEdits::default(),
        ));
        uncertain(vault.service.move_clip(&saved.id, "Archive"));
        uncertain(
            vault
                .service
                .remove_clip(&saved.id, Some(&saved.revision), |_| Ok(())),
        );
        fs::remove_file(artifact).unwrap();
        clip_stays_usable(&vault, &saved);
    }
}

/// A folder that cannot be opened may hold any number of claimants.
#[cfg(windows)]
#[test]
fn a_folder_that_cannot_be_opened_keeps_the_strict_answer() {
    let vault = made(false);
    let saved = clip(&vault, "Kept clip");
    let target = vault._temp.path().join("elsewhere");
    fs::create_dir(&target).unwrap();
    let link = vault.root.join("Linked");
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(&target)
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    assert_eq!(
        issue_at(&vault, &link),
        Some(ScanIssueKind::DirectoryOpenFailed)
    );
    uncertain(vault.service.find_by_id_readable(&saved.id));
    uncertain(vault.service.move_clip(&saved.id, "Archive"));
    fs::remove_dir(&link).unwrap();
}

/// The broken note can be opened to see what is wrong, but not changed here.
#[test]
fn a_note_with_broken_frontmatter_opens_but_is_not_edited() {
    let vault = made(false);
    let saved = clip(&vault, "Kept clip");
    let text = b"---\nid: broken\ntitle: [unclosed\n---\nbody\n";
    let path = put(&vault, "clips/broken.md", text);
    assert_eq!(
        issue_at(&vault, &path),
        Some(ScanIssueKind::FrontmatterParseFailed)
    );
    let broken = vault
        .service
        .scan()
        .unwrap()
        .items
        .into_iter()
        .find(|item| item.path == path)
        .expect("a note with broken frontmatter is still listed");
    assert_eq!(item(&vault, &broken.id).path, path);
    uncertain(vault.service.edit_clip(
        &broken.id,
        &broken.relative_path,
        &broken.revision,
        "changed",
        &ClipPropertyEdits::default(),
    ));
    uncertain(vault.service.move_clip(&broken.id, "Archive"));
    uncertain(
        vault
            .service
            .remove_clip(&broken.id, Some(&broken.revision), |_| Ok(())),
    );
    assert_eq!(fs::read(&path).unwrap(), text);
    assert_eq!(item(&vault, &saved.id).relative_path, saved.relative_path);
}

#[test]
fn hidden_broken_template_harms_only_itself() {
    for encrypted in [false, true] {
        let vault = made(encrypted);
        let saved = clip(&vault, "Kept clip");
        let bytes = b"---\ntags: [unfinished\n---\n";
        let path = put(&vault, "clips/.legacy/template.md", bytes);
        assert_eq!(issue_at(&vault, &path), Some(ScanIssueKind::FrontmatterParseFailed));
        strict_answers_stay(&vault, &saved);
        clip_stays_usable(&vault, &saved);
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
}

#[test]
fn hidden_claimants_are_not_unrelated_note_failures() {
    let vault = made(false);
    let saved = clip(&vault, "Kept clip");
    let hidden = format!("---\nid: {}\n---\n", saved.id);
    let broken = format!("---\nid: {}\ntitle: [unfinished\n---\n", saved.id);
    for text in [hidden, broken] {
        put(&vault, "clips/.legacy/copy.md", text.as_bytes());
        uncertain(vault.service.find_by_id_readable(&saved.id));
        uncertain(vault.service.edit_clip(
            &saved.id,
            &saved.relative_path,
            &saved.revision,
            "changed",
            &ClipPropertyEdits::default(),
        ));
        uncertain(vault.service.move_clip(&saved.id, "Archive"));
    }
}

#[test]
fn a_bad_note_does_not_bypass_revision_or_source_checks() {
    let vault = made(false);
    let saved = clip(&vault, "Kept clip");
    put(&vault, "Notes/from-notepad.md", &utf16("text"));
    let mut stale = saved.revision.clone();
    stale.size_bytes += 1;
    assert!(matches!(
        vault.service.edit_clip(
            &saved.id,
            &saved.relative_path,
            &stale,
            "changed",
            &ClipPropertyEdits::default()
        ),
        Err(Error::VaultRevisionConflict { .. })
    ));
    assert!(matches!(
        vault
            .service
            .rename_saved_clip(&saved.id, "", "Other", &stale),
        Err(Error::VaultRevisionConflict { .. })
    ));
    assert!(matches!(
        vault
            .service
            .remove_clip(&saved.id, Some(&stale), |_| panic!("unexpected deletion")),
        Err(Error::VaultRevisionConflict { .. })
    ));
    assert!(matches!(
        vault.service.move_clip_if(&saved.id, "Archive", |_| false),
        Err(Error::VaultPathOutside(_))
    ));
    assert_eq!(item(&vault, &saved.id).revision, saved.revision);
}
