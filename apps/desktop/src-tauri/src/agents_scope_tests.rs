//! What a key reaches by folder: every tool, with a key that names some
//! folders and one that has all of them. Keys are made through the Settings
//! command, the vault and the profile are made up and die with the test.
use super::*;
use crate::agents::window::service;
use crate::library::agent_reach::Limit;
use crate::library::agent_tools::Refusal;
use crate::library::documents::hub::answer;
use clipperfeed_core::folder_keys::FolderState;
use std::collections::HashMap;

/// The decision for every tool. A new tool has to be added here, with probes below.
const DECIDED: &[(&str, Limit)] = &[
    ("list_clip_folders", Limit::Clips), ("list_clips", Limit::Clips), ("search_clips", Limit::Clips),
    ("read_clip", Limit::Clips), ("save_clip", Limit::Clips), ("save_article_as_clip", Limit::Clips),
    ("create_clip_folder", Limit::Clips), ("move_clips", Limit::Clips),
    ("search_memory", Limit::Memory), ("read_memory", Limit::Memory), ("remember", Limit::Memory),
    ("update_memory", Limit::Memory), ("forget_memory", Limit::Memory),
    ("list_feeds", Limit::Feeds), ("list_categories", Limit::Feeds), ("discover_feeds", Limit::Feeds),
    ("add_feed", Limit::Feeds), ("rename_feed", Limit::Feeds), ("move_feed", Limit::Feeds),
    ("set_feed_paused", Limit::Feeds), ("refresh_feed", Limit::Feeds), ("list_articles", Limit::Feeds),
    ("read_article", Limit::Feeds), ("mark_articles", Limit::Feeds),
];

const ALL_ACTS: &[&str] = &["read_clips", "search", "save_clips", "manage_feeds"];

/// Words that exist only outside the folder "Work". A key for "Work" must never see one.
const OUTSIDE: &[&str] = &[
    "SECRET", "secretbody", "secrettag", "secret-host", "SecretCat", "Private", "Workshop", "canary-shop",
    "canary-root", "MEMO-canary", "\u{639}\u{631}\u{628}\u{64a}", "canary-ar", "PRIVAT",
];

struct Desk {
    dir: tempfile::TempDir,
    _base: tempfile::TempDir,
    catalog: crate::catalog::Catalog,
    access: AgentAccess,
    hub: AgentHub,
    vault: String,
    /// The made-up answer of the protected folders part.
    states: Arc<Mutex<HashMap<String, FolderState>>>,
    ids: HashMap<&'static str, String>,
    feed: String,
}

fn desk() -> Desk {
    let Bench { dir, mut inner, feed, .. } = bench();
    let base = tempfile::tempdir().unwrap();
    let catalog = crate::catalog::Catalog::open(base.path()).unwrap();
    let entry = catalog.register(&dir.path().join("Notes"), None).unwrap();
    let db = crate::catalog::directory(base.path(), &entry.vault_id).unwrap().join("vault.db");
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    let store = Arc::new(AgentAccessStore::open_scoped(&catalog.app_db(), &db).unwrap());
    store.save_settings(AgentSettings { enabled: true, port: free_port() }).unwrap();
    let states: Arc<Mutex<HashMap<String, FolderState>>> = Default::default();
    let fake = Arc::clone(&states);
    inner.hub.access = Arc::clone(&store);
    // Override only states explicitly supplied by a test.
    inner.hub.folder_state = Arc::new(move |root, folder| {
        let states = fake.lock().unwrap();
        let mut path = folder;
        loop {
            if let Some(state) = states.get(path) {
                return *state;
            }
            match path.rsplit_once('/') {
                Some((parent, _)) => path = parent,
                None => return clipperfeed_core::folder_keys::folder_state(root, folder),
            }
        }
    });
    inner.hub.state.library.watch_folders(Arc::clone(&store));
    let hub = inner.hub.clone();
    let access = AgentAccess(Arc::new(Mutex::new(Some(Arc::new(inner)))));
    let mut desk = Desk { dir, _base: base, catalog, access, hub, vault: entry.vault_id, states, ids: HashMap::new(), feed };
    let arabic = "\u{639}\u{631}\u{628}\u{64a}";
    for (name, title, folder, body, tag, category, url) in [
        ("work", "Plan alpha", Some("Work"), "Words about the plan", "worktag", Some("Shared"), "https://web.example/plan"),
        ("deep", "Deep note", Some("Work/Sub"), "Words about depth", "worktag", None, "https://web.example/deep"),
        ("shop", "Lathe canary-shop", Some("Workshop"), "Words about tools", "shoptag", None, "https://web.example/lathe"),
        ("private", "SECRET-TITLE-9f1", Some("Private"), "Words secretbody-77aa", "secrettag-55", Some("SecretCat"), "https://secret-host.example/x"),
        ("shared", "SECRET-OTHER", Some("Private"), "Words secretbody-2", "secrettag-55", Some("Shared"), "https://secret-host.example/y"),
        ("root", "Loose canary-root", None, "Words at the top", "roottag", None, "https://web.example/root"),
        ("memo", "MEMO-canary", Some("Memory"), "Words to remember", "memotag", None, ""),
        ("arabic", "canary-ar", Some(arabic), "Words in a folder with an Arabic name", "artag", None, "https://web.example/ar"),
    ] {
        let id = desk.hub.state.vault.lock().unwrap().write_clip(&WriteClipInput {
            title: title.into(), url: url.into(), body: body.into(), tags: vec![tag.into()],
            category: category.map(Into::into), subdir: folder.map(Into::into), ..Default::default()
        }).unwrap().id;
        desk.ids.insert(name, id);
    }
    desk.hub.state.library.vault_changed();
    desk
}

fn text(result: &Result<Value, Refusal>) -> String {
    match result {
        Ok(value) => value.to_string(),
        Err(refusal) => format!("{} {}", refusal.code, refusal.message),
    }
}

fn code(error: &ClipError) -> String {
    serde_json::to_value(error).unwrap()["code"].as_str().unwrap().to_owned()
}

impl Desk {
    fn clips(&self) -> std::path::PathBuf {
        self.dir.path().join("Notes").join("clips")
    }

    fn set(&self, folder: &str, state: FolderState) {
        self.states.lock().unwrap().insert(folder.into(), state);
    }

    fn shown(&self, folder: &str) -> &'static str {
        match (self.hub.folder_state)(&self.dir.path().join("Notes"), folder) {
            FolderState::Normal => "normal",
            FolderState::Locked => "locked",
            FolderState::Open => "open",
        }
    }

    /// The scope a form would send for "Only these folders".
    fn only(&self, folders: &[&str], memory: bool) -> Value {
        let folders: Vec<Value> = folders.iter().map(|path| json!({ "path": path, "protection": self.shown(path) })).collect();
        json!({ "vaultId": self.vault, "mode": "only", "memory": memory, "memoryProtection": self.shown("Memory"), "folders": folders })
    }

    fn all(&self, memory: bool) -> Value {
        json!({ "vaultId": self.vault, "mode": "all", "memory": memory, "folders": [] })
    }

    async fn settings(&self, cmd: &str, request: Value) -> Reply<Value> {
        service(&self.access, &self.catalog, cmd, &request).await
    }

    /// A key made by the Settings command: its id and the key itself.
    async fn key(&self, acts: &[&str], scope: Value) -> (String, String) {
        let made = self.settings("agent_key_add", json!({ "name": "Test", "acts": acts, "vaults": [self.vault], "scopes": [scope] })).await.unwrap();
        (made["key"]["id"].as_str().unwrap().to_owned(), made["secret"].as_str().unwrap().to_owned())
    }

    async fn grant(&self, acts: &[&str], scope: Value) -> Grant {
        let (_, secret) = self.key(acts, scope).await;
        self.hub.access.verify(&secret).unwrap().unwrap()
    }

    async fn ask(&self, grant: &Grant, tool: &str, arguments: Value) -> Result<Value, Refusal> {
        self.hub.call(grant, tool, arguments.as_object().unwrap().clone()).await
    }

    async fn folders(&self, grant: &Grant) -> Vec<String> {
        let listed = self.ask(grant, "list_clip_folders", json!({})).await.unwrap();
        let mut paths: Vec<String> = listed["folders"].as_array().unwrap().iter().map(|folder| folder["path"].as_str().unwrap().to_owned()).collect();
        paths.sort();
        paths
    }

    async fn titles(&self, grant: &Grant) -> Vec<String> {
        let listed = self.ask(grant, "list_clips", json!({ "limit": 50 })).await.unwrap();
        let mut titles: Vec<String> = listed["items"].as_array().unwrap().iter().map(|clip| clip["title"].as_str().unwrap().to_owned()).collect();
        titles.sort();
        titles
    }

    /// What the key list in Settings says about a key in the open vault.
    async fn scope_of(&self, key: &str) -> Value {
        let view = self.settings("agents_get", json!({})).await.unwrap();
        let key = view["keys"].as_array().unwrap().iter().find(|listed| listed["id"] == key).unwrap().clone();
        key["scopes"][0].clone()
    }

    /// Every file under a folder of the vault, to see that nothing was added or changed.
    fn files(&self, folder: &str) -> Vec<String> {
        fn walk(dir: &std::path::Path, found: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                if entry.path().is_dir() { walk(&entry.path(), found) } else { found.push(entry.path().display().to_string()) }
            }
        }
        let mut found = vec![];
        walk(&self.clips().join(folder), &mut found);
        found.sort();
        found
    }

    /// What a key tries on a tool, aimed at what lies outside its folders.
    fn probes(&self, tool: &str) -> Vec<Value> {
        let id = |name: &str| self.ids[name].clone();
        let by_id = |names: &[&str]| names.iter().map(|name| json!({ "id": id(name) })).collect::<Vec<_>>();
        let folders = ["Private", "Private/New", "private", "PRIVAT~1", "Workshop", "", "Work/../Private", "Work\\..\\Private",
            "Work/./../Private", "Work.", "Work /x", "Memory", "Nope", "Work/Fine"];
        let words = |query: &str| json!({ "query": query });
        let revision = "0000000000000000000000000000000000000000000000000000000000000000-1-1";
        match tool {
            "list_clip_folders" | "list_categories" => vec![json!({})],
            "list_clips" => vec![json!({ "limit": 50 }), json!({ "folder": "Private" }), json!({ "folder": "Workshop" }),
                json!({ "folder": "Memory" }), json!({ "tag": "secrettag-55" }), json!({ "folder": "" })],
            "search_clips" => vec![words("SECRET"), words("secretbody"), words("secrettag"), words("secret-host"), words("Private"),
                words("canary"), words("Words"), json!({ "query": "Words", "folder": "Private" })],
            "read_clip" => by_id(&["private", "shared", "shop", "root", "memo", "arabic", "work"]),
            "save_clip" => folders.iter().map(|folder| json!({ "title": "Probe", "markdown": "text", "folder": folder })).collect(),
            "save_article_as_clip" => folders.iter().map(|folder| json!({ "article_id": "e00", "folder": folder })).collect(),
            "create_clip_folder" => folders.iter().map(|folder| json!({ "path": format!("{folder}/Made") }))
                .chain([json!({ "path": "Private" }), json!({ "path": "Nope" })]).collect(),
            "move_clips" => vec![
                json!({ "ids": [id("private")], "folder": "Work" }), json!({ "ids": [id("work")], "folder": "Private" }),
                json!({ "ids": [id("work")], "folder": "" }), json!({ "ids": [id("shop")], "folder": "Work" }),
                json!({ "ids": [id("memo")], "folder": "Work" }), json!({ "ids": [id("work")], "folder": "Workshop" }),
                json!({ "ids": [id("work"), id("private")], "folder": "Work/Sub" }), json!({ "ids": [id("deep")], "folder": "Work/Sub" }),
            ],
            "search_memory" => vec![json!({}), words("MEMO")],
            "read_memory" => by_id(&["memo", "private"]),
            "remember" => vec![json!({ "title": "Probe", "content": "text" })],
            "update_memory" => vec![json!({ "id": id("memo"), "revision": revision, "content": "new" }),
                json!({ "id": id("private"), "revision": revision, "content": "new" })],
            "forget_memory" => vec![json!({ "id": id("memo"), "revision": revision }), json!({ "id": id("private"), "revision": revision })],
            "list_feeds" => vec![json!({}), json!({ "category": "SecretCat" })],
            "discover_feeds" => vec![json!({ "url": "http://127.0.0.1:9/" })],
            "add_feed" => vec![json!({ "url": "http://127.0.0.1:9/", "category": "Elsewhere" })],
            "rename_feed" => vec![json!({ "feed_id": self.feed, "title": "Renamed" })],
            "move_feed" => vec![json!({ "feed_id": self.feed, "category": "Elsewhere" })],
            "set_feed_paused" => vec![json!({ "feed_id": self.feed, "paused": true })],
            "refresh_feed" => vec![json!({ "feed_id": "no-such-feed" })],
            "list_articles" => vec![json!({}), json!({ "category": "SecretCat" })],
            "read_article" => vec![json!({ "id": "e00" })],
            "mark_articles" => vec![json!({ "ids": ["e00"], "read": true })],
            _ => vec![],
        }
    }
}

#[test]
fn agent_scope_every_tool_has_a_decision() {
    assert_eq!(agent_tools::limits(), DECIDED, "a tool was added or changed: decide how the folders of a key limit it");
    let desk = desk();
    for (tool, _) in agent_tools::limits() {
        assert!(!desk.probes(tool).is_empty(), "{tool} has no probes: write down what it may show a key that names one folder");
    }
}

/// Tools get clips, folders and places to write only from `Scoped`.
#[test]
fn agent_scope_tools_have_no_way_around_the_one_place() {
    let source = include_str!("library/agent_tools.rs");
    for banned in ["state.vault", "library.rows", "library.deleted_dir", "services::read_clip", "services::edit_clip",
        "folders_now", "categories_now", "write_clip(", "remove_clip(", "list_folders", "move_clip_if", "vault_root", "find_by_id"] {
        assert!(!source.contains(banned), "agent_tools.rs uses `{banned}`: go through agent_reach::Scoped");
    }
    for call in ["file_article(", "move_clips(", "create_folder("] {
        for (at, _) in source.match_indices(call) {
            let before = &source[..at];
            assert!(before.ends_with("scoped.") || before.ends_with("fn "), "agent_tools.rs calls `{call}` without Scoped");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_scope_no_tool_shows_anything_from_outside() {
    let desk = desk();
    std::fs::write(desk.clips().join("Private").join("photo.png"), b"\x89PNG\r\n\x1a\nsecret").unwrap();
    let before: Vec<Vec<String>> = ["Private", "Workshop", "Memory"].iter().map(|folder| desk.files(folder)).collect();
    let top = || std::fs::read_dir(desk.clips()).unwrap().count();
    let top_before = top();
    for memory in [false, true] {
        let grant = desk.grant(ALL_ACTS, desk.only(&["Work"], memory)).await;
        for (tool, limit) in agent_tools::limits() {
            for arguments in desk.probes(tool) {
                let result = desk.ask(&grant, tool, arguments.clone()).await;
                let said = text(&result);
                if limit == Limit::Memory && !memory {
                    assert_eq!(result.unwrap_err().code, "unknown_tool", "{tool}");
                    continue;
                }
                for word in OUTSIDE.iter().filter(|word| !(memory && **word == "MEMO-canary")) {
                    assert!(!said.contains(word), "{tool} {arguments} told a key for Work about `{word}`: {said}");
                }
            }
        }
        // Whatever it tried, nothing outside was written, moved or made.
        let after: Vec<Vec<String>> = ["Private", "Workshop"].iter().map(|folder| desk.files(folder)).collect();
        assert_eq!(after, before[..2]);
        assert_eq!(top(), top_before, "something was made at the top of Clips");
        assert!(!desk.clips().join("Nope").exists());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_scope_a_key_for_one_folder_works_inside_it() {
    let desk = desk();
    let grant = desk.grant(ALL_ACTS, desk.only(&["Work"], false)).await;
    let listed = desk.ask(&grant, "list_clip_folders", json!({})).await.unwrap();
    assert_eq!(listed, json!({ "total_clips": 2, "folders": [{ "path": "Work", "count": 2 }, { "path": "Work/Sub", "count": 1 }] }));
    assert_eq!(desk.titles(&grant).await, ["Deep note", "Plan alpha"]);
    let page = desk.ask(&grant, "list_clips", json!({ "limit": 1 })).await.unwrap();
    assert_eq!((page["total"].clone(), page["next_offset"].clone()), (json!(2), json!(1)));
    assert_eq!(desk.ask(&grant, "search_clips", json!({ "query": "Words" })).await.unwrap()["total"], 2);
    assert_eq!(desk.ask(&grant, "read_clip", json!({ "id": desk.ids["work"] })).await.unwrap()["title"], "Plan alpha");

    // Another spelling of the folder is the same folder, and a new folder inside it is inside.
    let saved = desk.ask(&grant, "save_clip", json!({ "title": "Made here", "markdown": "text", "folder": "work/New" })).await.unwrap();
    assert_eq!(saved["folder"], "Work/New");
    assert!(desk.clips().join("Work").join("New").is_dir());
    desk.ask(&grant, "create_clip_folder", json!({ "path": "Work/Made" })).await.unwrap();
    let copy = desk.ask(&grant, "save_article_as_clip", json!({ "article_id": "e00", "folder": "Work/Made" })).await.unwrap();
    let moved = desk.ask(&grant, "move_clips", json!({ "ids": [copy["id"]], "folder": "Work/Sub" })).await.unwrap();
    assert_eq!(moved["failed_ids"], json!([]));
    assert_eq!(desk.ask(&grant, "list_clips", json!({ "folder": "Work/Sub" })).await.unwrap()["total"], 2);

    // Categories count only what the key reaches, and a name used only outside is not there.
    let categories = desk.ask(&grant, "list_categories", json!({})).await.unwrap();
    let shared = categories["categories"].as_array().unwrap().iter().find(|category| category["name"] == "Shared").unwrap().clone();
    assert_eq!(shared["clips"], 1);
    assert!(categories["categories"].as_array().unwrap().iter().any(|category| category["name"] == "Rust" && category["feeds"] == 1));
    assert!(!categories.to_string().contains("SecretCat"));
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_scope_outside_and_missing_get_the_same_answer() {
    let desk = desk();
    let grant = desk.grant(ALL_ACTS, desk.only(&["Work"], false)).await;
    let memory = desk.grant(ALL_ACTS, desk.only(&["Work"], true)).await;
    let shared = &desk;
    let same = move |tool: &'static str, outside: Value, missing: Value, grant: Grant| {
        let desk = shared;
        async move {
            let (outside, missing) = (desk.ask(&grant, tool, outside).await, desk.ask(&grant, tool, missing).await);
            assert_eq!(outside, missing, "{tool} tells a folder or clip outside apart from one that does not exist");
            outside
        }
    };
    let (private, nobody) = (desk.ids["private"].clone(), "00000000-0000-4000-8000-000000000000");
    assert_eq!(same("read_clip", json!({ "id": private }), json!({ "id": nobody }), grant.clone()).await.unwrap_err().code, "clip_unavailable");
    same("read_clip", json!({ "id": desk.ids["memo"] }), json!({ "id": nobody }), grant.clone()).await.unwrap_err();
    same("list_clips", json!({ "folder": "Private" }), json!({ "folder": "Nope" }), grant.clone()).await.unwrap();
    same("search_clips", json!({ "query": "Words", "folder": "Private" }), json!({ "query": "Words", "folder": "Nope" }), grant.clone()).await.unwrap();
    same("search_clips", json!({ "query": "secretbody" }), json!({ "query": "nosuchwordanywhere" }), grant.clone()).await.unwrap();
    let saving = |folder: &str| json!({ "title": "Probe", "markdown": "text", "folder": folder });
    assert_eq!(same("save_clip", saving("Private"), saving("Nope"), grant.clone()).await.unwrap_err().code, "folder_unavailable");
    same("save_clip", saving("Private/Deeper"), saving("Nope/Deeper"), grant.clone()).await.unwrap_err();
    same("save_article_as_clip", json!({ "article_id": "e00", "folder": "Private" }), json!({ "article_id": "e00", "folder": "Nope" }), grant.clone()).await.unwrap_err();
    same("create_clip_folder", json!({ "path": "Private" }), json!({ "path": "Nope" }), grant.clone()).await.unwrap_err();
    same("create_clip_folder", json!({ "path": "Private/In" }), json!({ "path": "Nope/In" }), grant.clone()).await.unwrap_err();
    let moving = |id: &str, folder: &str| json!({ "ids": [id], "folder": folder });
    same("move_clips", moving(&desk.ids["work"], "Private"), moving(&desk.ids["work"], "Nope"), grant.clone()).await.unwrap_err();
    same("move_clips", moving(&private, "Work"), moving(nobody, "Work"), grant.clone()).await.unwrap_err();

    // With Memory: a clip outside is no memory, like an id nobody has.
    let note = desk.ask(&memory, "read_memory", json!({ "id": desk.ids["memo"] })).await.unwrap();
    let revision = note["revision"].clone();
    same("read_memory", json!({ "id": private }), json!({ "id": nobody }), memory.clone()).await.unwrap_err();
    same("update_memory", json!({ "id": private, "revision": revision, "content": "x" }),
        json!({ "id": nobody, "revision": revision, "content": "x" }), memory.clone()).await.unwrap_err();
    same("forget_memory", json!({ "id": private, "revision": revision }), json!({ "id": nobody, "revision": revision }), memory.clone()).await.unwrap_err();
    assert!(!desk.clips().join("Nope").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_scope_memory_is_its_own_choice() {
    let desk = desk();
    let names = |tools: Vec<rmcp::model::Tool>| tools.into_iter().map(|tool| tool.name.to_string()).collect::<Vec<_>>();
    for (scope, has) in [(desk.only(&["Work"], false), false), (desk.all(false), false), (desk.only(&[], true), true), (desk.all(true), true)] {
        let grant = desk.grant(ALL_ACTS, scope.clone()).await;
        let offered = names(desk.hub.offered(&grant).await.unwrap());
        assert_eq!(offered.len(), if has { 24 } else { 19 }, "{scope}");
        for tool in ["search_memory", "read_memory", "remember", "update_memory", "forget_memory"] {
            assert_eq!(offered.iter().any(|name| name == tool), has, "{tool} {scope}");
        }
        let recalled = desk.ask(&grant, "search_memory", json!({})).await;
        let in_clips = desk.titles(&grant).await.iter().any(|title| title == "MEMO-canary");
        let saved = desk.ask(&grant, "save_clip", json!({ "title": "Not a memory", "markdown": "x", "folder": "Memory" })).await;
        assert_eq!(saved.unwrap_err().code, "memory_folder");
        if has {
            assert_eq!(recalled.unwrap()["items"][0]["title"], "MEMO-canary");
            assert!(in_clips);
            let kept = desk.ask(&grant, "remember", json!({ "title": "Kept", "content": "A fact" })).await.unwrap();
            let changed = desk.ask(&grant, "update_memory", json!({ "id": kept["id"], "revision": kept["revision"], "content": "A new fact" })).await.unwrap();
            desk.ask(&grant, "forget_memory", json!({ "id": kept["id"], "revision": changed["revision"] })).await.unwrap();
        } else {
            assert_eq!(recalled.unwrap_err().code, "unknown_tool");
            assert_eq!(desk.ask(&grant, "remember", json!({ "title": "Kept", "content": "A fact" })).await.unwrap_err().code, "unknown_tool");
            assert!(!in_clips);
        }
    }
    // Memory alone reaches no other folder.
    let grant = desk.grant(ALL_ACTS, desk.only(&[], true)).await;
    assert_eq!(desk.folders(&grant).await, ["Memory"]);
    assert_eq!(desk.titles(&grant).await, ["MEMO-canary"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_scope_all_folders_and_no_folders() {
    let desk = desk();
    let all = desk.grant(ALL_ACTS, desk.all(false)).await;
    let arabic = "\u{639}\u{631}\u{628}\u{64a}";
    assert_eq!(desk.folders(&all).await, ["Private", "Work", "Work/Sub", "Workshop", arabic]);
    assert_eq!(desk.ask(&all, "list_clip_folders", json!({})).await.unwrap()["total_clips"], 7);
    desk.ask(&all, "save_clip", json!({ "title": "At the top", "markdown": "x" })).await.unwrap();
    desk.ask(&all, "save_clip", json!({ "title": "In a new folder", "markdown": "x", "folder": "Fresh/One" })).await.unwrap();

    // A key that was given no choice, and one with no folders left, reach nothing. Never everything.
    let made = desk.settings("agent_key_add", json!({ "name": "Bare", "acts": ALL_ACTS, "vaults": [desk.vault] })).await.unwrap();
    assert_eq!(made["key"]["scopes"][0], json!({ "vaultId": desk.vault, "mode": "only", "memory": false, "chosen": 0, "gone": 0, "folders": [] }));
    let bare = desk.hub.access.verify(made["secret"].as_str().unwrap()).unwrap().unwrap();
    let empty = desk.grant(ALL_ACTS, desk.only(&[], false)).await;
    for grant in [&bare, &empty] {
        assert_eq!(desk.ask(grant, "list_clip_folders", json!({})).await.unwrap(), json!({ "total_clips": 0, "folders": [] }));
        assert_eq!(desk.ask(grant, "list_clips", json!({})).await.unwrap()["total"], 0);
        assert_eq!(desk.ask(grant, "search_clips", json!({ "query": "Words" })).await.unwrap()["total"], 0);
        assert_eq!(desk.ask(grant, "read_clip", json!({ "id": desk.ids["work"] })).await.unwrap_err().code, "clip_unavailable");
        for folder in ["", "Work", "New"] {
            let saved = desk.ask(grant, "save_clip", json!({ "title": "No", "markdown": "x", "folder": folder })).await;
            assert_eq!(saved.unwrap_err().code, "folder_unavailable");
        }
        // Feeds lie in no folder: "Manage feeds" is its own right.
        assert_eq!(desk.ask(grant, "list_feeds", json!({})).await.unwrap()["total"], 1);
        assert_eq!(desk.ask(grant, "list_articles", json!({})).await.unwrap()["total"], 30);
    }
    // Damaged scope data is no access.
    let conn = rusqlite::Connection::open(desk.catalog.app_db()).unwrap();
    conn.execute("UPDATE agent_scope SET mode = 'everything' WHERE key_id = ?1", [&all.key_id]).unwrap();
    assert_eq!(desk.ask(&all, "list_clip_folders", json!({})).await.unwrap(), json!({ "total_clips": 0, "folders": [] }));
    conn.execute("DELETE FROM agent_scope WHERE key_id = ?1", [&all.key_id]).unwrap();
    assert_eq!(desk.ask(&all, "list_clips", json!({})).await.unwrap()["total"], 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_scope_a_folder_keeps_its_choice_only_while_it_is_that_folder() {
    let desk = desk();
    let state = &desk.hub.state;
    let (key, secret) = desk.key(ALL_ACTS, desk.only(&["Work"], false)).await;
    let grant = desk.hub.access.verify(&secret).unwrap().unwrap();

    // Renamed and moved in the app: the choice goes along.
    answer(state, "folder_rename", &json!({ "vaultId": "made-up", "path": "Work", "name": "Job" })).unwrap();
    assert_eq!(desk.folders(&grant).await, ["Job", "Job/Sub"]);
    answer(state, "folder_move", &json!({ "vaultId": "made-up", "path": "Job", "parent": "Workshop" })).unwrap();
    assert_eq!(desk.folders(&grant).await, ["Workshop/Job", "Workshop/Job/Sub"]);
    assert_eq!(desk.titles(&grant).await, ["Deep note", "Plan alpha"]);
    assert_eq!(desk.scope_of(&key).await["folders"][0]["path"], "Workshop/Job");

    // Renamed outside the app: it drops out, and the new name is not reached either.
    std::fs::rename(desk.clips().join("Workshop").join("Job"), desk.clips().join("Workshop").join("Renamed")).unwrap();
    state.library.vault_changed();
    assert_eq!(desk.ask(&grant, "list_clip_folders", json!({})).await.unwrap(), json!({ "total_clips": 0, "folders": [] }));
    let scope = desk.scope_of(&key).await;
    assert_eq!((scope["gone"].clone(), scope["folders"].clone(), scope["mode"].clone()), (json!(1), json!([]), json!("only")));

    // Named again, then deleted in the app and made again under the same name: not the chosen folder.
    desk.settings("agent_key_change", json!({ "id": key, "scopes": [desk.only(&["Workshop/Renamed"], false)] })).await.unwrap();
    assert_eq!(desk.titles(&grant).await, ["Deep note", "Plan alpha"]);
    answer(state, "folder_delete", &json!({ "vaultId": "made-up", "path": "Workshop/Renamed" })).unwrap();
    answer(state, "folder_add", &json!({ "vaultId": "made-up", "path": "Workshop/Renamed" })).unwrap();
    state.vault.lock().unwrap().write_clip(&WriteClipInput {
        title: "Later".into(), body: "x".into(), subdir: Some("Workshop/Renamed".into()), ..Default::default() }).unwrap();
    state.library.vault_changed();
    assert_eq!(desk.ask(&grant, "list_clip_folders", json!({})).await.unwrap(), json!({ "total_clips": 0, "folders": [] }));
    assert_eq!(desk.scope_of(&key).await["chosen"], 0);

    // Deleted and made again outside the app, under the same name.
    desk.settings("agent_key_change", json!({ "id": key, "scopes": [desk.only(&["Private"], false)] })).await.unwrap();
    assert_eq!(desk.folders(&grant).await, ["Private"]);
    std::fs::remove_dir_all(desk.clips().join("Private")).unwrap();
    std::fs::create_dir(desk.clips().join("Private")).unwrap();
    state.library.vault_changed();
    assert_eq!(desk.folders(&grant).await, Vec::<String>::new());
    assert_eq!(desk.ask(&grant, "save_clip", json!({ "title": "No", "markdown": "x", "folder": "Private" })).await.unwrap_err().code, "folder_unavailable");
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_scope_protected_folders_with_a_made_up_answer() {
    let desk = desk();
    // Chosen while they were normal.
    let (early, early_secret) = desk.key(ALL_ACTS, desk.only(&["Private", "Work"], true)).await;
    let early_grant = desk.hub.access.verify(&early_secret).unwrap().unwrap();
    let all = desk.grant(ALL_ACTS, desk.all(true)).await;
    assert!(desk.folders(&all).await.contains(&"Private".to_owned()));

    // Protected later: it leaves every key, also "All folders", until the owner adds it.
    desk.set("Private", FolderState::Open);
    desk.set("Memory", FolderState::Open);
    for grant in [&early_grant, &all] {
        assert!(!desk.folders(grant).await.iter().any(|path| path == "Private" || path == "Memory"));
        assert!(!text(&desk.ask(grant, "list_clips", json!({ "limit": 50 })).await).contains("SECRET"));
        assert_eq!(desk.ask(grant, "search_memory", json!({})).await.unwrap_err().code, "unknown_tool");
    }
    let scope = desk.scope_of(&early).await;
    assert_eq!(scope["folders"], json!([{ "path": "Private", "protection": "open", "left": true }, { "path": "Work", "protection": "normal", "left": false }]));
    assert_eq!(scope["memory"], false);

    // A form that still shows the folder as normal changes nothing.
    let old_form = json!({ "vaultId": desk.vault, "mode": "only", "memory": false, "folders": [{ "path": "Private", "protection": "normal" }] });
    let refused = desk.settings("agent_key_change", json!({ "id": early, "scopes": [old_form] })).await.unwrap_err();
    assert_eq!(code(&refused), "stale");
    assert_eq!(desk.scope_of(&early).await["folders"].as_array().unwrap().len(), 2);

    // Named as protected: reached while it is open.
    let (named, secret) = desk.key(ALL_ACTS, desk.only(&["Private"], true)).await;
    let grant = desk.hub.access.verify(&secret).unwrap().unwrap();
    assert_eq!(desk.folders(&grant).await, ["Memory", "Private"]);
    assert_eq!(desk.ask(&grant, "read_clip", json!({ "id": desk.ids["private"] })).await.unwrap()["title"], "SECRET-TITLE-9f1");
    desk.ask(&grant, "save_clip", json!({ "title": "In", "markdown": "x", "folder": "Private" })).await.unwrap();
    assert_eq!(desk.ask(&grant, "search_memory", json!({})).await.unwrap()["total"], 1);

    // Locked: for the agent it is exactly as if the folder did not exist.
    desk.set("Private", FolderState::Locked);
    desk.set("Memory", FolderState::Locked);
    // Keep the underlying rows readable to catch a tool bypassing its scope.
    let files = || ["Private", "Memory"].map(|folder| desk.files(folder));
    let before = files();
    for (tool, _) in agent_tools::limits() {
        for arguments in desk.probes(tool) {
            let said = text(&desk.ask(&grant, tool, arguments).await);
            for marker in OUTSIDE {
                assert!(!said.contains(*marker), "{tool} disclosed a hidden value");
            }
        }
    }
    assert_eq!(files(), before);
    let nobody = "00000000-0000-4000-8000-000000000000";
    assert_eq!(desk.ask(&grant, "list_clip_folders", json!({})).await.unwrap(), json!({ "total_clips": 0, "folders": [] }));
    assert_eq!(desk.ask(&grant, "read_clip", json!({ "id": desk.ids["private"] })).await, desk.ask(&grant, "read_clip", json!({ "id": nobody })).await);
    assert_eq!(desk.ask(&grant, "list_clips", json!({ "folder": "Private" })).await, desk.ask(&grant, "list_clips", json!({ "folder": "Nope" })).await);
    let saving = |folder: &str| json!({ "title": "Probe", "markdown": "x", "folder": folder });
    let (locked, missing) = (desk.ask(&grant, "save_clip", saving("Private")).await, desk.ask(&grant, "save_clip", saving("Nope")).await);
    assert_eq!(locked, missing);
    assert!(!text(&locked).contains("lock"), "{locked:?}");
    assert_eq!(desk.ask(&grant, "search_memory", json!({})).await.unwrap_err().code, "unknown_tool");
    for tool in ["list_clips", "list_categories"] {
        assert!(!text(&desk.ask(&all, tool, json!({})).await).contains("SECRET"));
    }
    // Only the owner's Settings page says so.
    let scope = desk.scope_of(&named).await;
    assert_eq!(scope["folders"], json!([{ "path": "Private", "protection": "locked", "left": false }]));
    assert_eq!(scope["memory"], true);
    let view = desk.settings("agents_get", json!({})).await.unwrap();
    assert_eq!(view["folders"]["memory"], "locked");
    assert!(view["folders"]["items"].as_array().unwrap().contains(&json!({ "path": "Private", "protection": "locked" })));
    assert!(!view["folders"]["items"].to_string().contains("Memory"));

    // Open again: back at once, and a parent that was chosen never opens a protected folder inside it.
    desk.set("Private", FolderState::Open);
    assert_eq!(desk.folders(&grant).await, ["Private"]);
    desk.set("Work/Sub", FolderState::Open);
    assert_eq!(desk.folders(&early_grant).await, ["Work"]);
    assert_eq!(desk.titles(&early_grant).await, ["Plan alpha"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_scope_a_move_does_not_fetch_a_picture_from_outside() {
    let desk = desk();
    std::fs::write(desk.clips().join("Private").join("photo.png"), b"\x89PNG\r\n\x1a\n0000").unwrap();
    let grant = desk.grant(ALL_ACTS, desk.only(&["Work"], false)).await;
    let outside = desk.ask(&grant, "save_clip", json!({ "title": "Borrows", "markdown": "![](../Private/photo.png)", "folder": "Work" })).await.unwrap();
    let missing = desk.ask(&grant, "save_clip", json!({ "title": "Borrows too", "markdown": "![](../Private/nothing.png)", "folder": "Work" })).await.unwrap();
    let own = desk.ask(&grant, "save_clip", json!({ "title": "Own", "markdown": "![](Sub/own.png)", "folder": "Work" })).await.unwrap();
    let moving = |clip: &Value| json!({ "ids": [clip["id"]], "folder": "Work/Sub" });
    let (there, not_there) = (desk.ask(&grant, "move_clips", moving(&outside)).await, desk.ask(&grant, "move_clips", moving(&missing)).await);
    assert_eq!(there.as_ref().unwrap_err().code, "picture_outside");
    assert_eq!(there, not_there, "the answer tells whether a file exists outside");
    let assets = desk.clips().parent().unwrap().join("assets");
    std::fs::create_dir(&assets).unwrap();
    std::fs::write(assets.join("photo.png"), b"\x89PNG\r\n\x1a\n0000").unwrap();
    let borrowed = desk.ask(&grant, "save_clip", json!({ "title": "External", "markdown": "![](../../assets/photo.png)", "folder": "Work" })).await.unwrap();
    assert_eq!(desk.ask(&grant, "move_clips", moving(&borrowed)).await, there);
    assert!(!desk.files("Work/Sub").iter().any(|file| file.ends_with(".png")));
    assert_eq!(desk.ask(&grant, "move_clips", moving(&own)).await.unwrap()["failed_ids"], json!([]));
    assert_eq!(desk.files("Work").iter().filter(|file| file.ends_with(".png")).count(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_scope_the_key_list_keeps_folder_names_of_other_vaults_to_themselves() {
    let desk = desk();
    std::fs::create_dir(desk.dir.path().join("Second")).unwrap();
    let other = desk.catalog.register(&desk.dir.path().join("Second"), None).unwrap().vault_id;
    let elsewhere = json!({ "vaultId": other, "mode": "all", "memory": true });
    let made = desk.settings("agent_key_add", json!({ "name": "Two", "acts": ["search"], "vaults": [desk.vault, other],
        "scopes": [desk.only(&["Work", "Workshop"], false), elsewhere] })).await.unwrap();
    assert_eq!(made["key"]["scopes"][1], json!({ "vaultId": other, "mode": "all", "memory": true, "chosen": 0, "gone": null, "folders": null }));
    assert_eq!(made["key"]["scopes"][0]["chosen"], 2);
    let id = made["key"]["id"].as_str().unwrap();
    // Folders of a vault that is not open cannot be chosen, and a vault not on the key has no scope.
    let with_folders = json!({ "vaultId": other, "mode": "only", "memory": false, "folders": [{ "path": "Work", "protection": "normal" }] });
    assert_eq!(code(&desk.settings("agent_key_change", json!({ "id": id, "scopes": [with_folders] })).await.unwrap_err()), "stale");
    let unknown = json!({ "vaultId": "no-such-vault", "mode": "all", "memory": true });
    assert_eq!(code(&desk.settings("agent_key_change", json!({ "id": id, "scopes": [unknown] })).await.unwrap_err()), "invalid_input");
    // Removing the key and taking that back keeps what it reached.
    let removed = desk.settings("agent_key_remove", json!({ "id": id })).await.unwrap();
    desk.settings("agent_key_remove_undo", removed["undo"].clone()).await.unwrap();
    let scope = desk.scope_of(id).await;
    assert_eq!(scope["folders"].as_array().unwrap().len(), 2);
    // No folder name is in the app's own database, which is never encrypted.
    let raw = std::fs::read(desk.catalog.app_db()).unwrap();
    assert!(!raw.windows(8).any(|bytes| bytes == b"Workshop"));
}

/// A real MCP session over HTTP with two keys, and a change in Settings while both are connected.
#[tokio::test(flavor = "multi_thread")]
async fn agent_scope_two_keys_over_http() {
    let desk = desk();
    let inner = desk.access.ready().unwrap();
    inner.apply().await.unwrap();
    let port = inner.store().settings().unwrap().port;
    assert!(inner.view().await.unwrap().running);
    let (narrow_id, narrow_secret) = desk.key(&["read_clips", "search", "save_clips"], desk.only(&["Work"], false)).await;
    let (_, wide_secret) = desk.key(ALL_ACTS, desk.all(true)).await;
    let narrow = connect(port, &narrow_secret).await.unwrap();
    let wide = connect(port, &wide_secret).await.unwrap();

    let names = |tools: Vec<rmcp::model::Tool>| tools.into_iter().map(|tool| tool.name.to_string()).collect::<Vec<_>>();
    let narrow_tools = names(narrow.list_all_tools().await.unwrap());
    assert_eq!(narrow_tools, ["list_clip_folders", "list_clips", "search_clips", "read_clip", "save_clip", "save_article_as_clip", "create_clip_folder", "move_clips"]);
    assert_eq!(names(wide.list_all_tools().await.unwrap()).len(), 24);

    assert_eq!(ok(&narrow, "list_clips", json!({})).await["total"], 2);
    assert_eq!(ok(&wide, "list_clips", json!({})).await["total"], 8);
    assert_eq!(ok(&narrow, "search_clips", json!({ "query": "secretbody" })).await["total"], 0);
    assert_eq!(ok(&wide, "search_clips", json!({ "query": "secretbody" })).await["total"], 2);
    let private = json!({ "id": desk.ids["private"] });
    assert_eq!(ok(&wide, "read_clip", private.clone()).await["title"], "SECRET-TITLE-9f1");
    let (_, outside) = call(&narrow, "read_clip", private.clone()).await;
    let (_, missing) = call(&narrow, "read_clip", json!({ "id": "00000000-0000-4000-8000-000000000000" })).await;
    assert_eq!(outside, missing);
    assert_eq!(refused(&narrow, "save_clip", json!({ "title": "No", "markdown": "x", "folder": "Private" })).await, "folder_unavailable");
    assert_eq!(refused(&narrow, "search_memory", json!({})).await, "unknown_tool");
    assert_eq!(ok(&wide, "search_memory", json!({})).await["total"], 1);
    let seen = ok(&narrow, "list_clip_folders", json!({})).await.to_string() + &ok(&narrow, "list_clips", json!({ "limit": 50 })).await.to_string();
    for word in OUTSIDE {
        assert!(!seen.contains(word), "{word}");
    }

    // The owner changes the key while the agent is connected: the next call already follows it.
    desk.settings("agent_key_change", json!({ "id": narrow_id, "scopes": [desk.only(&["Private"], true)] })).await.unwrap();
    assert_eq!(ok(&narrow, "read_clip", private.clone()).await["title"], "SECRET-TITLE-9f1");
    assert_eq!(refused(&narrow, "read_clip", json!({ "id": desk.ids["work"] })).await, "clip_unavailable");
    assert_eq!(names(narrow.list_all_tools().await.unwrap()).len(), 13);
    // The folder is locked: gone at once, with the answer of a folder that is not there.
    desk.set("Private", FolderState::Locked);
    let (_, locked) = call(&narrow, "read_clip", private).await;
    assert_eq!(locked, missing);
    assert_eq!(ok(&narrow, "list_clip_folders", json!({})).await["folders"], json!([{ "path": "Memory", "count": 1 }]));
    assert_eq!(ok(&wide, "list_clips", json!({})).await["total"], 6);
    // No tool unlocks a folder or takes a password for one.
    for tool in wide.list_all_tools().await.unwrap() {
        let shape = serde_json::to_string(&tool.input_schema).unwrap().to_lowercase();
        assert!(!tool.name.contains("unlock") && !shape.contains("password") && !shape.contains("unlock"), "{}", tool.name);
    }
    narrow.cancel().await.unwrap();
    wide.cancel().await.unwrap();
    inner.running.lock().await.take().unwrap().end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn draft_move_through_mcp_keeps_the_unsaved_edit_private() {
    use crate::library::documents::clip;
    let desk = desk();
    let state = &desk.hub.state;
    let id = &desk.ids["work"];
    let request = json!({"id":id,"draft":"one","markdown":"unsaved"});
    clip(state, "draft_keep", &request).unwrap();
    {
        let vault = state.vault.lock().unwrap();
        vault.create_folder("Safe").unwrap();
        let key = Arc::new(vault_crypto::Vault::generate(uuid::Uuid::new_v4()).unwrap());
        let (_, wrap) = key.wrap_recovery().unwrap();
        vault.seal_folder("Safe", key, &wrap, &wrap).unwrap();
    }
    let grant = desk.grant(ALL_ACTS, desk.only(&["Work","Safe"], false)).await;
    let moved = desk.ask(&grant, "move_clips", json!({"ids":[id],"folder":"Safe"})).await.unwrap();
    assert_eq!(moved["moved_ids"], json!([id]));
    assert!(clip(state, "clip_get", &request).unwrap()["draft"]["markdown"] == "unsaved");
    state.vault.lock().unwrap().lock_folder("Safe").unwrap();
    let db = clipperfeed_core::storage::open(&state.feed.db_path).unwrap();
    let value: String = db.query_row("SELECT value FROM library_documents WHERE kind='draft' AND id=?",
        [id], |row| row.get(0)).unwrap();
    assert!(!value.contains("unsaved") && value.contains("sealed"));
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_scope_real_folder_follows_its_id_and_disappears_at_lock() {
    let desk = desk();
    let key = Arc::new(vault_crypto::Vault::generate(uuid::Uuid::new_v4()).unwrap());
    let (_, wrap) = key.wrap_recovery().unwrap();
    {
        let vault = desk.hub.state.vault.lock().unwrap();
        vault.create_folder("Safe/Sub").unwrap();
        vault.seal_folder("Safe", key.clone(), &wrap, &wrap).unwrap();
    }
    let named = desk.grant(ALL_ACTS, desk.only(&["Safe"], false)).await;
    let all = desk.grant(ALL_ACTS, desk.all(false)).await;
    let save = |folder: &str| json!({ "folder": folder, "title": "Inside", "markdown": "test" });
    let saved = desk.ask(&named, "save_clip", save("Safe/Sub")).await.unwrap();
    let read = json!({ "id": saved["id"] });
    let both = desk.grant(ALL_ACTS, desk.only(&["Safe", "Work"], false)).await;
    let out = desk.ask(&both, "move_clips", json!({"ids":[saved["id"]], "folder":"Work"})).await.unwrap();
    assert_eq!(out["failed_ids"], json!([saved["id"]]));
    assert_eq!(desk.folders(&named).await, ["Safe", "Safe/Sub"]);
    assert_eq!(desk.titles(&named).await, ["Inside"]);
    assert!(!desk.titles(&all).await.contains(&"Inside".to_owned()));
    assert!(desk.ask(&all, "read_clip", read.clone()).await.is_err());
    {
        let vault = desk.hub.state.vault.lock().unwrap();
        vault.relocate_folder("Safe", "Renamed").unwrap();
        vault.create_folder("Safe").unwrap();
    }
    desk.hub.state.library.vault_changed();
    assert_eq!(desk.folders(&named).await, ["Renamed", "Renamed/Sub"]);
    assert!(desk.ask(&named, "read_clip", read.clone()).await.is_ok());
    desk.hub.state.vault.lock().unwrap().lock_folder("Renamed").unwrap();
    let missing = desk.ask(&named, "save_clip", save("Missing")).await.unwrap_err();
    for code in ["folder_locked", "folder_damaged"] {
        assert_eq!(Refusal::from(ClipError::new(code, "Renamed")), missing);
    }
    assert_eq!(desk.ask(&named, "save_clip", save("Renamed")).await.unwrap_err(), missing);
    assert!(desk.folders(&named).await.is_empty());
    assert!(desk.titles(&named).await.is_empty());
    assert_eq!(desk.ask(&named, "read_clip", read).await,
        desk.ask(&named, "read_clip", json!({ "id": "missing" })).await);
    assert_eq!(desk.scope_of(&named.key_id).await["folders"][0]["protection"], "locked");
}
