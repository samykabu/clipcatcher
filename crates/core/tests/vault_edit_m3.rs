use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Barrier;
use std::time::{Duration, UNIX_EPOCH};

use chrono::NaiveDate;
use clipperfeed_core::{
    ClipEditRefusal, ClipProperty,
    ClipPropertyEdit::{Clear, Set},
    ClipPropertyEdits, Error, Frontmatter, VaultItem, VaultRevision, VaultService, WriteClipResult,
};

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
        let config = temp.path().join("config.toml");
        let mut service = VaultService::new(Some(&config)).unwrap();
        service.choose_vault(&root, Some(&config)).unwrap();
        Self {
            _temp: temp,
            root,
            service,
        }
    }

    fn write(&self, relative: &str, source: impl AsRef<[u8]>) -> PathBuf {
        let path = self.root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, source).unwrap();
        path
    }

    fn item(&self, relative: &str) -> VaultItem {
        self.service
            .scan()
            .unwrap()
            .items
            .into_iter()
            .find(|item| item.relative_path == relative)
            .unwrap_or_else(|| panic!("missing indexed path {relative}"))
    }

    fn edit(
        &self,
        item: &VaultItem,
        body: &str,
        edits: &ClipPropertyEdits,
    ) -> clipperfeed_core::Result<WriteClipResult> {
        self.service
            .edit_clip(&item.id, &item.relative_path, &item.revision, body, edits)
    }
}

fn title(value: &str) -> ClipPropertyEdits {
    ClipPropertyEdits {
        title: Some(value.into()),
        ..Default::default()
    }
}

fn day() -> NaiveDate {
    NaiveDate::from_ymd_opt(2028, 2, 29).unwrap()
}

fn fenced(yaml: &str, body: &str) -> String {
    format!("---\n{yaml}---\n{body}")
}

fn names(dir: &Path) -> Vec<PathBuf> {
    let mut names: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    names.sort();
    names
}

#[test]
fn writer_shape_splices_all_properties_and_verbatim_body() {
    let vault = Vault::new();
    let source = concat!(
        "\u{feff}--- \r\n",
        "# héader 🪶\r\n",
        "'id': clip\r\n",
        "\"title\": |- # title comment\r\n",
        "  Old\r\n",
        "  title\r\n",
        "\r\n",
        "url: 'https://old.test'   # url comment\r\n",
        "date: '2026-06-10T08:09:10.123400+03:30'\r\n",
        "tags:\r\n",
        "- one\r\n",
        "- two # end of tags\r\n",
        "category: old\r\n",
        "feed_source: old\r\n",
        "---  \r\n",
        "old\nbody\r\n"
    );
    let path = vault.write("clips/a.md", source);
    let item = vault.item("clips/a.md");
    let body = "\r\n# New\nBody\r\nno final terminator";
    let result = vault
        .edit(
            &item,
            body,
            &ClipPropertyEdits {
                title: Some("Title: \"🪶\"\nsecond".into()),
                url: Set("https://new.test/a#b".into()),
                capture_date: Set(day()),
                tags: Some(vec!["z".into(), "a: #".into()]),
                category: Clear,
                feed_source: Set("https://new.test/feed".into()),
                ..Default::default()
            },
        )
        .unwrap();
    let expected = concat!(
        "\u{feff}--- \r\n",
        "# héader 🪶\r\n",
        "'id': clip\r\n",
        "\"title\": \"Title: \\\"🪶\\\"\\u000Asecond\" # title comment\r\n",
        "\r\n",
        "url: \"https://new.test/a#b\"   # url comment\r\n",
        "date: \"2028-02-29T08:09:10.123400+03:30\"\r\n",
        "tags:\r\n",
        "  [\"z\", \"a: #\"] # end of tags\r\n",
        "category: null\r\n",
        "feed_source: \"https://new.test/feed\"\r\n",
        "---  \r\n"
    );
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        format!("{expected}{body}")
    );
    assert!(result.replaced && !result.collision_renamed);
    assert_eq!(
        (&result.id, &result.relative_path),
        (&item.id, &item.relative_path)
    );
    assert_eq!(result.revision, VaultRevision::of_path(&path).unwrap());
    let reindexed = vault.item("clips/a.md");
    assert_eq!(reindexed.revision, result.revision);
    let second = vault
        .edit(&reindexed, body, &ClipPropertyEdits::default())
        .unwrap();
    assert!(!second.replaced);
    assert_eq!(second.revision, result.revision);
}

#[test]
fn unknown_shapes_and_recursive_metadata_remain_byte_identical() {
    let vault = Vault::new();
    let yaml = concat!(
        "id: clip\n",
        "title: \"Old & * #\"\n",
        "# metadata\n",
        "wikilink: '[[Some page]]'\n",
        "number: 0x2a\n",
        "bool: false\n",
        "aliases: ['name', 'other']\n",
        "'<<': ordinary\n",
        "mapping: {author: 'Ada', list: [1, 2]}\n",
        "literal: |\n  title: untouched\n",
        "tagged: !example opaque\n",
        "nested: {<<: {a: true}}\n",
        "cycle: &dup [*dup]\n",
        "other: &dup hi\n",
        "uses: *dup\n",
    );
    let path = vault.write("note.md", fenced(yaml, "old"));
    let original = vault.item("note.md");
    let first = vault
        .edit(&original, "new\r\n", &ClipPropertyEdits::default())
        .unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), fenced(yaml, "new\r\n"));
    let scanned = vault.item("note.md");
    assert_eq!(scanned.revision, first.revision);
    vault
        .edit(
            &scanned,
            "new\r\n",
            &title("New & * #\u{85}\u{2028}\u{2029}"),
        )
        .unwrap();
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        fenced(
            &yaml.replace("\"Old & * #\"", "\"New & * #\\u0085\\u2028\\u2029\""),
            "new\r\n"
        )
    );
}

#[test]
fn uniform_indent_insertion_implicit_values_and_collection_styles() {
    let vault = Vault::new();
    let source = concat!(
        "  # before first pair\n",
        "  'id': clip\n",
        "  title: >- # folded\n",
        "    old\n",
        "    title\n",
        "  category: # keep implicit comment\n",
        "  tags:\n",
        "    - one\n",
        "    - \"two # literal\"\n",
        "  custom: |\n",
        "    trailing\n",
        "\n"
    );
    let path = vault.write("note.md", fenced(source, "body\r\n"));
    let item = vault.item("note.md");
    vault
        .edit(
            &item,
            "body\r\n",
            &ClipPropertyEdits {
                title: Some("updated".into()),
                capture_date: Set(day()),
                tags: Some(vec![]),
                category: Set("false".into()),
                feed_source: Set("feed".into()),
                ..Default::default()
            },
        )
        .unwrap();
    let out = fs::read_to_string(&path).unwrap();
    assert!(out.starts_with("---\n  # before first pair\n"));
    assert!(out.find("  date: \"2028-02-29\"\n").unwrap() < out.find("  'id': clip\n").unwrap());
    assert!(out.contains("  title: \"updated\" # folded\n"));
    assert!(out.contains("  category: \"false\" # keep implicit comment\n"));
    assert!(out.contains("  tags:\n    []\n"));
    assert!(out.ends_with("  custom: |\n    trailing\n\n---\nbody\r\n"));
    let item = vault.item("note.md");
    vault
        .edit(
            &item,
            "body\r\n",
            &ClipPropertyEdits {
                tags: Some(vec!["one".into(), "two".into()]),
                category: Clear,
                feed_source: Clear,
                ..Default::default()
            },
        )
        .unwrap();
    let out = fs::read_to_string(&path).unwrap();
    assert!(out.contains("  tags:\n    [\"one\", \"two\"]\n"));
    assert!(out.contains("  category: null # keep implicit comment\n"));
    assert!(out.contains("  feed_source: null\n"));
}

#[test]
fn block_tag_children_keep_the_list_boundary_and_adjacent_trivia() {
    let vault = Vault::new();
    let yaml = concat!(
        "id: clip\n",
        "tags:\n",
        "- |-\n",
        "  first\n",
        "  # part of the string\n",
        "- >-\n",
        "  second\n",
        "  line\n",
        "\n",
        "# unrelated comment\n",
        "category: keep\n",
    );
    let path = vault.write("note.md", fenced(yaml, "body"));
    let item = vault.item("note.md");
    let edits = ClipPropertyEdits {
        tags: Some(vec!["one\nline".into(), "two".into()]),
        ..Default::default()
    };
    vault.edit(&item, "body", &edits).unwrap();
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        "---\nid: clip\ntags:\n  [\"one\\u000Aline\", \"two\"]\n\n# unrelated comment\ncategory: keep\n---\nbody"
    );
}

#[test]
fn full_date_formats_and_clears_preserve_source_spelling() {
    for (original, suffix) in [
        ("2026-06-10", ""),
        ("2026-06-10T08:09", "T08:09"),
        ("2026-06-10 08:09:10.000100", " 08:09:10.000100"),
        ("2026-06-10t08:09:10z", "t08:09:10z"),
        (
            "2026-06-10T08:09:10.123456789123-00:00",
            "T08:09:10.123456789123-00:00",
        ),
        ("2026-06-10T08:09:10-04:30", "T08:09:10-04:30"),
        ("", ""),
    ] {
        let vault = Vault::new();
        let path = vault.write("note.md", fenced(&format!(
            "id: clip\n  # not an entry\n'date': '{original}' # keep\nurl: 'https://old.test' # URL\n"
        ), ""));
        let item = vault.item("note.md");
        vault
            .edit(
                &item,
                "",
                &ClipPropertyEdits {
                    capture_date: Set(day()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(fs::read_to_string(&path)
            .unwrap()
            .contains(&format!("'date': \"2028-02-29{suffix}\" # keep")));
        let item = vault.item("note.md");
        vault
            .edit(
                &item,
                "",
                &ClipPropertyEdits {
                    capture_date: Clear,
                    url: Clear,
                    ..Default::default()
                },
            )
            .unwrap();
        let out = fs::read_to_string(&path).unwrap();
        assert!(out.contains("'date': \"\" # keep\nurl: \"\" # URL\n"));
        let item = vault.item("note.md");
        let receipt = vault
            .edit(
                &item,
                "",
                &ClipPropertyEdits {
                    capture_date: Clear,
                    url: Clear,
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(!receipt.replaced);
    }
}

#[test]
fn unrecognized_dates_can_stay_or_clear_but_cannot_shift() {
    for value in [
        "June 10th",
        "2026-02-30T12:30:10Z",
        "2026-01-01T25:10",
        "2026-01-01T12:30:10+24:00",
        "2026-01-01T12:30Z",
        "2026-01-01T12:30:",
    ] {
        let vault = Vault::new();
        let source = fenced(
            &format!("id: clip\ntitle: Old\ndate: '{value}' # keep\n"),
            "original",
        );
        let path = vault.write("note.md", &source);
        let item = vault.item("note.md");
        assert!(
            matches!(
                vault.edit(
                    &item,
                    "rejected",
                    &ClipPropertyEdits {
                        capture_date: Set(day()),
                        ..Default::default()
                    }
                ),
                Err(Error::VaultEditUnsupported {
                    property: ClipProperty::CaptureDate,
                    reason: ClipEditRefusal::UnsupportedCaptureDate
                })
            ),
            "{value}"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), source);
        vault.edit(&item, "changed", &title("New")).unwrap();
        assert!(fs::read_to_string(&path)
            .unwrap()
            .contains(&format!("date: '{value}' # keep")));
        vault
            .edit(
                &vault.item("note.md"),
                "changed",
                &ClipPropertyEdits {
                    capture_date: Clear,
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(fs::read_to_string(&path)
            .unwrap()
            .contains("date: \"\" # keep"));
    }
}

#[test]
fn structural_refusals_leave_body_and_artifact_list_intact() {
    use ClipEditRefusal::*;
    for (yaml, property, reason, edit) in [
        (
            "id: clip\ntitle: &a Old\nurl: &b https://old.test\n",
            ClipProperty::Title,
            AnchorOrAlias,
            ClipPropertyEdits {
                url: Set("https://new.test".into()),
                ..title("New")
            },
        ),
        (
            "id: clip\nx: &a Old\ntitle: *a\n",
            ClipProperty::Title,
            AnchorOrAlias,
            title("New"),
        ),
        (
            "id: clip\n&a title: Old\n",
            ClipProperty::Title,
            AnchorOrAlias,
            title("New"),
        ),
        (
            "id: clip\nx: &a title\n*a: Old\n",
            ClipProperty::Title,
            AnchorOrAlias,
            title("New"),
        ),
        (
            "&root\nid: clip\ntitle: Old\n",
            ClipProperty::Title,
            AnchorOrAlias,
            title("New"),
        ),
        (
            "id: clip\nx: &a {title: Inherited}\n<<: *a\ntitle: Old\n",
            ClipProperty::Title,
            MergeAtRoot,
            title("New"),
        ),
        (
            "{id: clip, title: Old}\n",
            ClipProperty::Title,
            UnlocalizableValue,
            title("New"),
        ),
        (
            "{}\n",
            ClipProperty::Title,
            UnlocalizableValue,
            title("New"),
        ),
        (
            "id: clip\n? title\n: Old\n",
            ClipProperty::Title,
            UnlocalizableValue,
            title("New"),
        ),
        (
            "id: clip\ntitle: !!str Old\n",
            ClipProperty::Title,
            UnlocalizableValue,
            title("New"),
        ),
        (
            "id: clip\ntags:\n- one # keep\n- two\n",
            ClipProperty::Tags,
            UnlocalizableValue,
            ClipPropertyEdits {
                tags: Some(vec![]),
                ..Default::default()
            },
        ),
        (
            "id: clip\ntags: [one, # keep\n two]\n",
            ClipProperty::Tags,
            UnlocalizableValue,
            ClipPropertyEdits {
                tags: Some(vec![]),
                ..Default::default()
            },
        ),
        (
            "id: clip\ntags: [&a one, *a]\n",
            ClipProperty::Tags,
            AnchorOrAlias,
            ClipPropertyEdits {
                tags: Some(vec![]),
                ..Default::default()
            },
        ),
    ] {
        let vault = Vault::new();
        let path = vault.write("note.md", fenced(yaml, "original\n"));
        let before = names(&vault.root);
        let item = vault.item("note.md");
        let error = vault.edit(&item, "must not be saved", &edit).unwrap_err();
        assert!(
            matches!(error, Error::VaultEditUnsupported { property: p, reason: r } if p == property && r == reason),
            "expected {property:?}/{reason:?}, got {error:?} for {yaml:?}"
        );
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            fenced(yaml, "original\n")
        );
        assert_eq!(names(&vault.root), before);
        vault
            .edit(&item, "body only\r\n", &ClipPropertyEdits::default())
            .unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            fenced(yaml, "body only\r\n")
        );
    }
}

#[test]
fn equal_decoded_edits_bypass_localization_and_closer_eof_uses_original_separator() {
    let vault = Vault::new();
    let source = "\u{feff}---\r\n{id: clip, title: 'Same', tags: [], category: null}\r\n--- ";
    let path = vault.write("note.md", source);
    let equal = ClipPropertyEdits {
        tags: Some(vec![]),
        category: Clear,
        ..title("Same")
    };
    let item = vault.item("note.md");
    let receipt = vault.edit(&item, "", &equal).unwrap();
    assert!(!receipt.replaced);
    assert_eq!(receipt.revision, item.revision);
    assert_eq!(fs::read_to_string(&path).unwrap(), source);
    vault.edit(&item, "body", &equal).unwrap();
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        format!("{source}\r\nbody")
    );
}

#[test]
fn legacy_notes_preserve_synthetic_id_and_take_defaults_from_pre_save_mtime() {
    for (source, newline, date_edit, expected_date) in [
        (
            "\u{feff}first\r\nsecond\n",
            "\r\n",
            Set(day()),
            "2028-02-29T08:09:10.123Z",
        ),
        ("first\nsecond\r\n", "\n", Clear, ""),
        (
            "no newline",
            "\n",
            clipperfeed_core::ClipPropertyEdit::Keep,
            "2026-06-10T08:09:10.123Z",
        ),
    ] {
        let vault = Vault::new();
        let path = vault.write("archive/file stem.md", source);
        let modified = chrono::DateTime::parse_from_rfc3339("2026-06-10T08:09:10.123Z").unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(
                UNIX_EPOCH + Duration::from_millis(modified.timestamp_millis() as u64),
            ))
            .unwrap();
        let first = vault.item("archive/file stem.md");
        assert!(first.synthetic_id);
        let body = source.trim_start_matches('\u{feff}');
        let result = vault
            .edit(
                &first,
                body,
                &ClipPropertyEdits {
                    capture_date: date_edit,
                    ..Default::default()
                },
            )
            .unwrap();
        let out = fs::read_to_string(&path).unwrap();
        let marker = if source.starts_with('\u{feff}') {
            "\u{feff}"
        } else {
            ""
        };
        assert!(out.starts_with(&format!(
            "{marker}---{newline}title: \"file stem\"{newline}"
        )));
        assert!(out.ends_with(&format!("---{newline}{body}")));
        let frontmatter = Frontmatter::parse(&out).unwrap().0;
        assert_eq!(frontmatter.id, None);
        assert_eq!(frontmatter.date, expected_date);
        let next = vault.item("archive/file stem.md");
        assert_eq!(next.id, first.id);
        assert_eq!(next.revision, result.revision);
        assert!(
            vault
                .edit(&next, "second save", &title("New title"))
                .unwrap()
                .replaced
        );
        assert_eq!(vault.item("archive/file stem.md").id, first.id);
    }
}

#[test]
fn fenced_legacy_id_spellings_and_empty_headers_are_preserved() {
    for yaml in [
        "",
        "# only a comment\n",
        "--- # empty YAML document\n...\n",
        "id: null # keep\n",
        "id: '  ' # keep\n",
        "alias: thing\n",
    ] {
        let vault = Vault::new();
        let path = vault.write("note.md", fenced(yaml, "old"));
        let original = vault.item("note.md");
        assert!(original.synthetic_id);
        vault
            .edit(&original, "new", &ClipPropertyEdits::default())
            .unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), fenced(yaml, "new"));
        let current = vault.item("note.md");
        assert_eq!(current.id, original.id);
        vault.edit(&current, "new", &title("Saved title")).unwrap();
        let out = fs::read_to_string(&path).unwrap();
        for line in yaml.lines() {
            assert!(out.contains(&format!("{line}\n")));
        }
        assert_eq!(Frontmatter::parse(&out).unwrap().0.date, "");
        assert_eq!(vault.item("note.md").id, original.id);
    }
}

#[test]
fn missing_moved_duplicate_or_uncertain_targets_never_stage() {
    let vault = Vault::new();
    let text = fenced("id: clip\ntitle: &a Old\n", "body");
    let path = vault.write("note.md", &text);
    let item = vault.item("note.md");
    let moved = vault.root.join("moved.md");
    fs::rename(&path, &moved).unwrap();
    assert!(matches!(
        vault.edit(&item, "draft", &title("New")),
        Err(Error::VaultEditPathMismatch { .. })
    ));
    let duplicate = vault.write("duplicate.md", &text);
    assert!(matches!(
        vault.edit(&item, "draft", &title("New")),
        Err(Error::AmbiguousVaultId { .. })
    ));
    fs::remove_file(duplicate).unwrap();
    for broken in [
        b"---\ntitle: broken".as_slice(),
        b"\xff",
        b"---\ntitle: [incompatible]\n---\n",
        b"---\ntitle: first\ntitle: duplicate\n---\n",
    ] {
        let foreign = vault.write("foreign.md", broken);
        assert!(matches!(
            vault.edit(&item, "draft", &title("New")),
            Err(Error::VaultLookupUncertain { .. })
        ));
        fs::remove_file(foreign).unwrap();
    }
    assert_eq!(fs::read_to_string(&moved).unwrap(), text);
    let removed = vault.item("moved.md");
    let mangled = vault.write("moved.md", "---\nid: clip\n");
    assert!(matches!(
        vault.edit(&removed, "draft", &title("New")),
        Err(Error::VaultLookupUncertain { .. })
    ));
    fs::remove_file(mangled).unwrap();
    let names_before = names(&vault.root);
    assert!(matches!(
        vault.edit(&item, "draft", &title("New")),
        Err(Error::FileNotFound(_))
    ));
    assert_eq!(names(&vault.root), names_before);
}

#[test]
fn stale_same_size_mtime_reused_and_malformed_inputs_are_rejected() {
    let vault = Vault::new();
    let path = vault.write("note.md", fenced("id: clip\ntitle: &a Old\n", "old"));
    let item = vault.item("note.md");
    let prior_time = fs::metadata(&path).unwrap().modified().unwrap();
    let changed = fenced("id: clip\ntitle: &a Old\n", "NEW");
    fs::write(&path, &changed).unwrap();
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(prior_time))
        .unwrap();
    let observed = VaultRevision::of_path(&path).unwrap();
    assert_eq!(
        (observed.size_bytes, observed.modified_ms),
        (item.revision.size_bytes, item.revision.modified_ms)
    );
    assert_ne!(observed.content_hash, item.revision.content_hash);
    assert!(matches!(
        vault.edit(&item, "draft", &title("New")),
        Err(Error::VaultRevisionConflict { .. })
    ));
    let mut bad = item.clone();
    bad.revision.content_hash.clear();
    assert!(matches!(
        vault.edit(&bad, "draft", &title("New")),
        Err(Error::SerializeError(_))
    ));
    for (id, relative) in [
        (" ", "note.md"),
        ("clip", "../note.md"),
        ("clip", "dir\\note.md"),
        ("clip", "/note.md"),
    ] {
        assert!(matches!(
            vault
                .service
                .edit_clip(id, relative, &observed, "draft", &title("New")),
            Err(Error::InvalidClipEdit { property: None, .. })
        ));
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), changed);
}

#[test]
fn invalid_property_sets_do_not_save() {
    let vault = Vault::new();
    let source = fenced("id: clip\n", "old");
    let path = vault.write("note.md", &source);
    let item = vault.item("note.md");
    let before = names(&vault.root);
    for (property, edit) in [
        (ClipProperty::Title, title(" \t")),
        (
            ClipProperty::Url,
            ClipPropertyEdits {
                url: Set("file:///clip".into()),
                ..Default::default()
            },
        ),
        (
            ClipProperty::Url,
            ClipPropertyEdits {
                url: Set("/relative".into()),
                ..Default::default()
            },
        ),
        (
            ClipProperty::CaptureDate,
            ClipPropertyEdits {
                capture_date: Set(NaiveDate::from_ymd_opt(10000, 1, 1).unwrap()),
                ..Default::default()
            },
        ),
        (
            ClipProperty::Category,
            ClipPropertyEdits {
                category: Set(" ".into()),
                ..Default::default()
            },
        ),
        (
            ClipProperty::FeedSource,
            ClipPropertyEdits {
                feed_source: Set(" ".into()),
                ..Default::default()
            },
        ),
    ] {
        assert!(matches!(vault.edit(&item, "draft", &edit),
            Err(Error::InvalidClipEdit { property: Some(field), .. }) if field == property));
        assert_eq!(fs::read_to_string(&path).unwrap(), source);
        assert_eq!(names(&vault.root), before);
    }
}

#[test]
fn actual_readonly_note_is_rejected_inside_and_outside_clips() {
    let vault = Vault::new();
    for relative in ["clips/clip.md", "archive/note.md"] {
        let source = fenced("id: clip\n", "old");
        let path = vault.write(relative, &source);
        let item = vault.item(relative);
        let mut read_only = fs::metadata(&path).unwrap().permissions();
        let original = read_only.clone();
        read_only.set_readonly(true);
        fs::set_permissions(&path, read_only).unwrap();
        let result = vault.edit(&item, "draft", &ClipPropertyEdits::default());
        fs::set_permissions(&path, original).unwrap();
        assert!(
            matches!(result, Err(Error::VaultDestinationReadOnly { path: denied }) if denied == item.path)
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), source);
        assert_eq!(names(path.parent().unwrap()), [path.clone()]);
        fs::remove_file(path).unwrap();
    }
}

#[test]
fn two_writers_cannot_both_commit_one_revision() {
    let vault = Vault::new();
    let path = vault.write("note.md", fenced("id: clip\n", "old"));
    let item = vault.item("note.md");
    let start = Barrier::new(2);
    let results = std::thread::scope(|scope| {
        let run = |body| {
            start.wait();
            vault.edit(&item, body, &ClipPropertyEdits::default())
        };
        let writer = scope.spawn(move || run("first"));
        [run("second"), writer.join().unwrap()]
    });
    let successes: Vec<_> = results
        .iter()
        .filter_map(|result| result.as_ref().ok())
        .collect();
    assert_eq!(successes.len(), 1, "{results:?}");
    assert_eq!(
        successes[0].revision,
        VaultRevision::of_path(&path).unwrap()
    );
    assert!(
        results
            .iter()
            .any(|result| matches!(result, Err(Error::VaultRevisionConflict { .. }))),
        "{results:?}"
    );
    assert_eq!(
        names(&vault.root)
            .into_iter()
            .filter(|p| p.extension().is_some_and(|s| s == "md"))
            .count(),
        1
    );
}

#[test]
fn edit_uses_actual_parent_permissions_independent_of_clips() {
    let vault = Vault::new();
    let original = fenced("id: clip\n", "original");
    let path = vault.write("archive/item.md", &original);
    let clips = vault.root.join("clips");
    let parent = path.parent().unwrap();
    let item = vault.item("archive/item.md");
    let denied = deny_directory_writes(parent);
    let result = vault.edit(&item, "draft", &ClipPropertyEdits::default());
    drop(denied);
    assert!(
        matches!(result, Err(Error::VaultDestinationReadOnly { ref path }) if Some(path.as_path()) == item.path.parent()),
        "{result:?}"
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    assert_eq!(names(parent), [path.clone()]);

    let denied = deny_directory_writes(&clips);
    let receipt = vault.edit(&item, "different draft", &ClipPropertyEdits::default());
    drop(denied);
    assert!(receipt.unwrap().replaced);
    assert!(fs::read_to_string(&path)
        .unwrap()
        .ends_with("different draft"));
}

#[cfg(windows)]
fn deny_directory_writes(path: &Path) -> impl Drop {
    use std::process::Command;
    struct Restore {
        path: PathBuf,
        user: String,
    }
    impl Drop for Restore {
        fn drop(&mut self) {
            let restored = Command::new("icacls")
                .arg(&self.path)
                .args(["/remove:d", &self.user])
                .output()
                .unwrap();
            assert!(restored.status.success(), "{restored:?}");
        }
    }
    let user = Command::new("whoami").output().unwrap();
    assert!(user.status.success());
    let user = String::from_utf8_lossy(&user.stdout).trim().to_owned();
    let denied = Command::new("icacls")
        .arg(path)
        .args(["/deny", &format!("{user}:(WD)")])
        .output()
        .unwrap();
    assert!(denied.status.success(), "{denied:?}");
    Restore {
        path: path.into(),
        user,
    }
}

#[cfg(not(windows))]
fn deny_directory_writes(path: &Path) -> impl Drop {
    use std::os::unix::fs::PermissionsExt;
    struct Restore {
        path: PathBuf,
        permissions: fs::Permissions,
    }
    impl Drop for Restore {
        fn drop(&mut self) {
            fs::set_permissions(&self.path, self.permissions.clone()).unwrap();
        }
    }
    let permissions = fs::metadata(path).unwrap().permissions();
    fs::set_permissions(
        path,
        fs::Permissions::from_mode(permissions.mode() & !0o222),
    )
    .unwrap();
    Restore {
        path: path.into(),
        permissions,
    }
}

#[test]
fn source_local_publication_properties() {
    let vault = Vault::new();
    let path = vault.write("note.md", "---\nid: paper\ncustom: keep # important\n---\nbody");
    vault.edit(&vault.item("note.md"), "body", &ClipPropertyEdits {
        author: Set("ليلى".into()), published: Set("2026-12-25".into()), ..Default::default()
    }).unwrap();
    let text = fs::read_to_string(path).unwrap();
    assert!(text.contains("custom: keep # important"));
    let fm = Frontmatter::parse(&text).unwrap().0;
    assert_eq!(fm.author.as_deref(), Some("ليلى"));
    assert_eq!(fm.published.as_deref(), Some("2026-12-25"));
}
