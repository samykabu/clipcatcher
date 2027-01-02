//! Reading a folder that Obsidian manages: which vaults it knows, what is in one, and a note of it as
//! a clip. Nothing here writes, and nothing in such a folder is ever changed.
use crate::frontmatter::Frontmatter;
use serde_yaml::{Mapping, Value};
use std::{
    collections::{BTreeSet, HashSet},
    io,
    path::{Path, PathBuf},
};

/// A vault in Obsidian's own list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Known {
    pub path: PathBuf,
    /// When it was last opened, in milliseconds.
    pub opened: Option<i64>,
    /// It was open when Obsidian last wrote its list.
    pub open: bool,
}

/// The list in Obsidian's settings file `obsidian.json`, last opened first.
pub fn known(text: &str) -> Vec<Known> {
    let list: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
    let mut known: Vec<_> = list["vaults"]
        .as_object()
        .into_iter()
        .flat_map(|vaults| vaults.values())
        .filter_map(|vault| {
            Some(Known {
                path: PathBuf::from(vault["path"].as_str().filter(|path| !path.is_empty())?),
                opened: vault["ts"].as_i64(),
                open: vault["open"] == true,
            })
        })
        .collect();
    known.sort_by(|a, b| b.opened.cmp(&a.opened).then_with(|| a.path.cmp(&b.path)));
    known
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    /// Below the vault, with `/`.
    pub path: String,
    pub size: u64,
    pub note: bool,
    /// Only online: reading it would download it.
    pub online: bool,
}
#[derive(Debug, Default)]
pub struct Survey {
    pub files: Vec<File>,
    pub folders: Vec<String>,
    /// Folders that could not be looked into, and links, which are not followed.
    pub left: Vec<(String, &'static str)>,
}
impl Survey {
    pub fn notes(&self) -> usize {
        self.files.iter().filter(|file| file.note).count()
    }
    pub fn canvases(&self) -> usize {
        self.files.iter().filter(|file| file.path.to_lowercase().ends_with(".canvas")).count()
    }
    pub fn bytes(&self) -> u64 {
        self.files.iter().map(|file| file.size).sum()
    }
}

/// Every file of the vault. What begins with a dot is not part of it for Obsidian either: its
/// settings, its trash, and what other programs keep there. `go`: false stops the look.
pub fn survey(root: &Path, go: impl Fn() -> bool) -> io::Result<Survey> {
    let mut found = Survey::default();
    let mut dirs = vec![(root.to_owned(), String::new())];
    while let Some((dir, at)) = dirs.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if at.is_empty() => return Err(error),
            Err(_) => {
                found.left.push((at, "unreadable"));
                continue;
            }
        };
        for entry in entries {
            if !go() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let Ok(entry) = entry else { continue };
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                found.left.push((format!("{at}{}", name.to_string_lossy()), "name"));
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            let path = format!("{at}{name}");
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
                found.left.push((path, "unreadable"));
                continue;
            };
            // A link could lead out of the vault, or around in it. Of the folders that are only
            // online, the content is found all the same.
            if is_link(&entry.path(), &meta) {
                found.left.push((path, "link"));
            } else if meta.is_dir() {
                dirs.push((entry.path(), format!("{path}/")));
                found.folders.push(path);
            } else {
                let note = path.to_lowercase().ends_with(".md");
                found.files.push(File { size: meta.len(), note, online: crate::migrate::online_only(&meta), path });
            }
        }
    }
    found.files.sort_by(|a, b| a.path.cmp(&b.path));
    found.folders.sort();
    found.left.sort();
    Ok(found)
}
#[cfg(windows)]
fn is_link(path: &Path, meta: &std::fs::Metadata) -> bool {
    // A cloud placeholder is a reparse point too, and no link: only a link has a target.
    meta.file_type().is_symlink() || std::fs::read_link(path).is_ok()
}
#[cfg(not(windows))]
fn is_link(_: &Path, meta: &std::fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(on) => Some(on.to_string()),
        _ => None,
    }
}
/// An id that this app gives, and so takes for its own.
fn own_id(id: &str) -> bool {
    uuid::Uuid::parse_str(id.strip_prefix("rss-").unwrap_or(id)).is_ok_and(|id| id.get_version_num() == 4)
}
/// Obsidian takes tags as a list, or as words with commas or spaces between them, with or without `#`.
fn tags(value: &Value) -> Vec<String> {
    let words: Vec<String> = match value {
        Value::Sequence(list) => list.iter().filter_map(scalar).collect(),
        Value::String(text) => text.split([',', ' ']).map(str::to_owned).collect(),
        other => scalar(other).into_iter().collect(),
    };
    let mut seen = HashSet::new();
    words.iter().map(|tag| tag.trim().trim_start_matches('#').to_owned())
        .filter(|tag| !tag.is_empty() && seen.insert(tag.to_lowercase())).collect()
}

/// A note as a clip: with the `id`, the title and the date a clip has. The text below the properties
/// is the same to the byte, and every property stays. One that a clip writes in another way keeps its
/// value under the name `obsidian_…`. Properties that are not valid stay above the text as they are.
///
/// `name` is the file's name without its ending, which is what Obsidian shows as the title.
pub fn clip(text: &str, name: &str, date: &str, id: &str) -> String {
    convert(text, name, date, id, true)
}
/// The same for a vault that has clips already: the note always gets `id`. One it brought along may be
/// the id of a clip that is there, so it is only kept as `obsidian_id`.
pub fn clip_among_others(text: &str, name: &str, date: &str, id: &str) -> String {
    convert(text, name, date, id, false)
}
fn convert(text: &str, name: &str, date: &str, id: &str, keep_id: bool) -> String {
    let (yaml, body) = match split(text) {
        Some((yaml, body)) => (yaml, body),
        None => ("", text.trim_start_matches('\u{feff}')),
    };
    let end = if text.contains("\r\n") { "\r\n" } else { "\n" };
    // The `{{title}}` of a template reads as YAML of another meaning.
    let parsed = if yaml.contains("{{") { None } else if yaml.trim().is_empty() { Some(Mapping::new()) } else { serde_yaml::from_str::<Value>(yaml).ok().and_then(|value| match value {
        Value::Mapping(map) => Some(map),
        Value::Null => Some(Mapping::new()),
        _ => None,
    }) };
    let Some(mut map) = parsed else { return above(text, name, date, id, end) };
    let mut changed = false;
    let mut aside: Vec<(String, Value)> = Vec::new();
    if let Some(value) = map.get("id").filter(|value| !keep_id || !value.as_str().is_some_and(own_id)).cloned() {
        aside.push(("id".into(), value));
    }
    for key in ["title", "url", "date", "category", "feed_source"] {
        match map.get(key) {
            None | Some(Value::String(_)) => {}
            Some(value) => {
                let value = value.clone();
                match scalar(&value) {
                    Some(text) => { map.insert(key.into(), Value::String(text)); }
                    None if value.is_null() => { map.remove(key); }
                    None => aside.push((key.into(), value)),
                }
                changed = true;
            }
        }
    }
    if let Some(value) = map.get("tags").cloned() {
        let list = Value::Sequence(tags(&value).into_iter().map(Value::String).collect());
        if list != value {
            map.insert("tags".into(), list);
            changed = true;
        }
    } else if let Some(value) = map.get("tag").cloned() {
        map.insert("tags".into(), Value::Sequence(tags(&value).into_iter().map(Value::String).collect()));
        changed = true;
    }
    for (key, value) in aside {
        map.remove(key.as_str());
        map.insert(format!("obsidian_{key}").into(), value);
        changed = true;
    }
    let blank = |map: &Mapping, key: &str| map.get(key).and_then(Value::as_str).is_none_or(|text| text.trim().is_empty());
    let mut added = Mapping::new();
    for (key, value) in [("id", id), ("title", name), ("date", date)] {
        if blank(&map, key) {
            changed |= map.remove(key).is_some();
            added.insert(key.into(), value.into());
        }
    }
    let lines = |map: &Mapping| if map.is_empty() { String::new() } else { serde_yaml::to_string(map).unwrap_or_default().replace('\n', end) };
    let kept = if changed { lines(&map) } else if yaml.trim().is_empty() { String::new() } else { yaml.to_owned() };
    let document = format!("---{end}{}{kept}---{end}{body}", lines(&added));
    // YAML has more in it than a clip reads, for example the same key twice.
    if Frontmatter::parse_preserving_body(&document).is_ok_and(|(read, _, same)| read.id.is_some() && same == body) {
        return document;
    }
    above(text, name, date, id, end)
}
/// The note with everything it has, its properties too, as the text of a clip.
fn above(text: &str, name: &str, date: &str, id: &str, end: &str) -> String {
    let head = Frontmatter { id: Some(id.into()), title: name.into(), date: date.into(), ..Default::default() };
    let head = serde_yaml::to_string(&head).unwrap_or_default().replace('\n', end);
    format!("---{end}{head}---{end}{end}{}", text.trim_start_matches('\u{feff}'))
}
fn split(text: &str) -> Option<(&str, &str)> {
    let first = text.split_inclusive('\n').next()?;
    if first.trim_start_matches('\u{feff}').trim_end() != "---" {
        return None;
    }
    let mut at = first.len();
    for line in text[at..].split_inclusive('\n') {
        if line.trim_end() == "---" {
            return Some((&text[first.len()..at], &text[at + line.len()..]));
        }
        at += line.len();
    }
    None
}

/// What the links of a note name: `[[Note]]`, `![[picture.png]]` and `[words](Folder/Note.md)`,
/// without headings. Nothing in code is a link.
pub fn links(text: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut fence: Option<&str> = None;
    for line in text.lines() {
        let start = line.trim_start();
        if let Some(mark) = ["```", "~~~"].into_iter().find(|mark| start.starts_with(mark)) {
            fence = match fence { None => Some(mark), Some(open) if open == mark => None, open => open };
            continue;
        }
        if fence.is_some() {
            continue;
        }
        for (n, part) in line.split('`').enumerate() {
            if n % 2 == 1 {
                continue;
            }
            for link in part.split("[[").skip(1).filter_map(|rest| rest.split_once("]]").map(|(link, _)| link)) {
                let link = link.split(['#', '|', '^']).next().unwrap_or_default().trim().trim_end_matches('\\');
                if !link.is_empty() {
                    found.insert(link.to_owned());
                }
            }
            for link in part.split("](").skip(1).filter_map(|rest| rest.split_once(')').map(|(link, _)| link)) {
                let link = link.trim().trim_matches(['<', '>']).split('#').next().unwrap_or_default();
                if link.to_lowercase().ends_with(".md") && !link.contains(':') {
                    found.insert(crate::text::percent_decoded(link));
                }
            }
        }
    }
    found
}

/// The files of a vault by the names a link may give them.
pub struct Names(HashSet<String>);
impl Names {
    pub fn new<'a>(files: impl Iterator<Item = &'a str>) -> Self {
        let mut names = HashSet::new();
        for file in files {
            let file = file.to_lowercase();
            let bare = file.strip_suffix(".md").map(str::to_owned);
            for path in [Some(file), bare].into_iter().flatten() {
                names.insert(format!("*{}", path.rsplit('/').next().unwrap_or(&path)));
                names.insert(path);
            }
        }
        Self(names)
    }
    /// A link in a note of `folder` leads to a file: by its path from the top or from the note, or by
    /// its name alone wherever the file is.
    pub fn has(&self, folder: &str, link: &str) -> bool {
        let link = link.replace('\\', "/").to_lowercase();
        let link = link.trim_start_matches('/');
        self.0.contains(link)
            || !link.contains('/') && self.0.contains(&format!("*{link}"))
            || crate::text::resolve_link(&folder.to_lowercase(), link).is_some_and(|path| self.0.contains(&path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const ID: &str = "3b241101-e2bb-4255-8caf-4136c566a962";
    const DATE: &str = "2021-05-04T10:00:00Z";

    #[test]
    fn the_list_of_obsidian_is_read() {
        let list = known(r#"{"vaults":{"a":{"path":"D:\\Old","ts":5},"b":{"path":"D:\\New","ts":9,"open":true},"c":{"ts":1}},"x":1}"#);
        assert_eq!(list.len(), 2);
        assert_eq!((list[0].path.to_str(), list[0].open, list[0].opened), (Some("D:\\New"), true, Some(9)));
        assert!(known("not json").is_empty());
    }

    fn read(text: &str) -> (Frontmatter, String, String) {
        let made = clip(text, "My note", DATE, ID);
        let (head, yaml, body) = Frontmatter::parse_preserving_body(&made).expect(&made);
        (head, yaml.to_owned(), body.to_owned())
    }

    #[test]
    fn a_note_becomes_a_clip_and_keeps_its_text_and_properties() {
        let (head, _, body) = read("# Title\r\n\r\nText [[Other]]\r\n");
        assert_eq!((head.id.as_deref(), head.title.as_str(), head.date.as_str()), (Some(ID), "My note", DATE));
        assert_eq!(body, "# Title\r\n\r\nText [[Other]]\r\n");

        // Valid properties stay to the letter, comments included.
        let yaml = "aliases: [A, B]  # two\ntags:\n  - one\nrating: 5\n";
        let (head, kept, body) = read(&format!("---\n{yaml}---\n\nText\n"));
        assert!(kept.ends_with(yaml), "{kept}");
        assert_eq!(head.tags, ["one"]);
        assert_eq!(body, "\nText\n");

        let (head, ..) = read("\u{feff}---\ntitle: Own\ndate: 2020-01-01\n---\nx");
        assert_eq!((head.title.as_str(), head.date.as_str()), ("Own", "2020-01-01"));
    }

    #[test]
    fn properties_written_another_way_are_read_and_none_is_lost() {
        let (head, yaml, _) = read("---\nid: 42\ntitle: 2024\ntags: '#a, b #A'\ncategory: [x, y]\nurl:\n---\ntext\n");
        assert_eq!((head.id.as_deref(), head.title.as_str()), (Some(ID), "2024"));
        assert_eq!(head.tags, ["a", "b"]);
        assert_eq!(head.category, None);
        assert!(yaml.contains("obsidian_id: 42") && yaml.contains("obsidian_category:"), "{yaml}");
        let (head, ..) = read("---\ntags:\n---\ntext\n");
        assert!(head.tags.is_empty());
        assert_eq!(read("---\ntag: single\n---\n").0.tags, ["single"]);
        // An id of this app is kept.
        let own = "6fa459ea-ee8a-4ca4-894e-db77e160355e";
        assert_eq!(read(&format!("---\nid: {own}\n---\n")).0.id.as_deref(), Some(own));
    }

    #[test]
    fn properties_that_are_not_valid_stay_with_the_text() {
        for text in ["---\ntitle: {{title}}\ndate: {{date}}\n---\nbody\n", "---\na: 1\na: 2\n---\nbody\n", "---\n- list\n---\nbody\n", "---\nnever closed\n"] {
            let (head, _, body) = read(text);
            assert_eq!((head.id.as_deref(), head.title.as_str()), (Some(ID), "My note"), "{text}");
            assert!(body.ends_with(text), "{body}");
        }
    }

    #[test]
    fn links_are_found_outside_code_and_checked_as_obsidian_does() {
        let text = "[[Note#Part|words]] ![[pic.png|200]] [x](Sub/Other%20one.md#h) [web](https://a.b/c.md)\n`[[no]]`\n```\n[[never]]\n```\n[[Gone]] [[ ]]\n| [[Cell\\|x]] |";
        let found = links(text);
        assert_eq!(found.iter().map(String::as_str).collect::<Vec<_>>(), ["Cell", "Gone", "Note", "Sub/Other one.md", "pic.png"]);
        let names = Names::new(["A/Note.md", "A/Sub/Other one.md", "Files/Pic.png", "B/Cell.md"].into_iter());
        let broken: Vec<_> = found.iter().filter(|link| !names.has("A", link)).collect();
        assert_eq!(broken, ["Gone"]);
        assert!(names.has("", "A/Note") && !names.has("", "B/Note"));
    }

    #[test]
    fn a_vault_is_surveyed_without_its_settings_and_trash() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for (path, text) in [("a.md", "x"), ("Sub/b.MD", "yy"), ("Sub/c.canvas", "{}"), (".obsidian/app.json", "{}"), (".trash/old.md", "z"), ("Sub/.hidden.md", "h")] {
            std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            std::fs::write(root.join(path), text).unwrap();
        }
        std::fs::create_dir(root.join("Empty")).unwrap();
        let found = survey(root, || true).unwrap();
        assert_eq!(found.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["Sub/b.MD", "Sub/c.canvas", "a.md"]);
        assert_eq!((found.notes(), found.canvases(), found.bytes()), (2, 1, 5));
        assert_eq!(found.folders, ["Empty", "Sub"]);
        assert!(survey(root, || false).is_err());
    }
}
