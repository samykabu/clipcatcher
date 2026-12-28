use super::*;

#[test]
fn command_map_is_registered() {
    let file = "apps/desktop/src/api/contract/commands.ts";
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let source = std::fs::read_to_string(root.join(file)).unwrap_or_else(|_| {
        let branch = std::process::Command::new("git")
            .args(["show", &format!("part/cm-contract:{file}")])
            .output()
            .unwrap();
        assert!(branch.status.success());
        String::from_utf8(branch.stdout).unwrap()
    });
    let handlers = include_str!("../../../commands.rs");
    let mut checked = 0;
    for line in source.lines() {
        let Some((name, _)) = line.trim().split_once(": Cmd<") else {
            continue;
        };
        if source.lines().any(|l| {
            l.trim().starts_with(&format!("{name}: m("))
                && (l.contains("m(\"lock\"") || l.contains("m(\"encryption\""))
                && (l.contains(", \"encrypt\",") || l.contains(", \"migrate\","))
        }) {
            continue;
        }
        assert!(
            handlers
                .lines()
                .any(|l| l.trim().trim_end_matches(',').rsplit("::").next() == Some(name)),
            "Missing {name}"
        );
        checked += 1;
    }
    assert!(checked > 100);
    println!("{checked} registered commands");
}

#[test]
fn window_answers() {
    let temp = tempfile::tempdir().unwrap();
    let s = crate::build_state(
        temp.path().join("vault.db"),
        Some(temp.path().join("config.json")),
    )
    .unwrap();
    s.vault
        .lock()
        .unwrap()
        .choose_vault(&temp.path().join("notes"), None)
        .unwrap();
    let mut answers = json!({});
    output::registration_samples(temp.path(), &mut answers);
    answers["feed_find"]=found_feeds(&s,vec![crate::services::FeedCandidate{url:"https://example.org/rss".into(),title:Some("Example".into()),format:"rss".into(),validated:true}]).unwrap();
    macro_rules! call {
        ($cmd:literal,$request:expr) => {{
            let mut r = $request;
            r["vaultId"] = json!("one");
            let answer = match $cmd {
                c if c.starts_with("vault_settings")
                    || c.starts_with("canvas")
                    || c.starts_with("view")
                    || c.starts_with("layout") =>
                {
                    records(&s, c, &r)
                }
                c if matches!(c, "searches_list" | "search_save" | "search_delete") => {
                    searches::run(&s, c, &r)
                }
                c if matches!(c, "clips_page" | "clips_groups" | "folders_tree") => {
                    listing(&s, c, &r)
                }
                c if matches!(
                    c,
                    "clip_create"
                        | "clip_from_address"
                        | "clip_links"
                        | "clip_get"
                        | "clip_save"
                        | "clip_titles"
                        | "clip_by_title"
                ) =>
                {
                    clip(&s, c, &r)
                }
                c => data(&s, c, &r),
            }
            .unwrap_or_else(|e| panic!("{}: {:?}", $cmd, e));
            answers[$cmd] = answer.clone();
            answer
        }};
    }
    std::fs::write(temp.path().join("notes/Journal.md"),"My own note").unwrap();
    let other = call!("other_notes", json!({}));
    call!("other_note_get", json!({"id":other[0]["id"]}));
    call!("folder_add", json!({"path":"Research"}));
    call!("folder_rename", json!({"path":"Research","name":"Notes"}));
    call!("folder_set_default", json!({"path":"Notes"}));
    call!("vault_settings_get", json!({}));
    call!(
        "vault_settings_set",
        json!({"change":{"feedsUnreadOnly":true}})
    );
    let note = call!(
        "clip_create",
        json!({"title":"Sample","markdown":"Hello world"})
    );
    let id = &note["id"];
    let source = clip(
        &s,
        "clip_create",
        &json!({"title":"Links","markdown":"[[Sample]]","folder":""}),
    )
    .unwrap();
    call!("clip_get", json!({"id":id}));
    call!("clip_links", json!({"id":id}));
    call!("clip_by_title", json!({"title":"Sample"}));
    assert_eq!(call!("clip_titles", json!({"text":"Sam"}))[0]["relativePath"], note["relativePath"]);
    let renamed = call!(
        "clip_save",
        json!({"id":id,"expectedRevision":note["revision"],"markdown":"Hello again","properties":{"title":"Example"}})
    );
    assert_eq!(renamed["relinked"], 1);
    assert_ne!(renamed["relativePath"], note["relativePath"]);
    assert_eq!(
        clip(&s, "clip_get", &source).unwrap()["markdown"]
            .as_str()
            .unwrap()
            .trim(),
        "[[Example]]"
    );
    call!("clip_progress_set", json!({"id":id,"progress":40}));
    call!("clip_suggestion_dismiss", json!({"id":id}));
    call!("clips_mark", json!({"ids":[id],"read":true}));
    let cat = call!("category_add", json!({"name":"Projects"}));
    call!(
        "clips_set_category",
        json!({"ids":[id],"categoryId":cat["id"]})
    );
    call!("categories_list", json!({}));
    let page = call!("clips_page", json!({"query":{"sort":"title"}}));
    let anchor = &page["items"][1]["id"];
    let switched = listing(&s, "clips_page", &json!({"query":{"sort":"title"},"anchorId":anchor,"limit":1})).unwrap();
    assert_eq!(&switched["items"][0]["id"], anchor);
    assert_eq!(switched["total"], 2);
    call!("clips_groups", json!({"query":{},"by":"folder"}));
    call!("tags_list", json!({}));
    call!("other_notes", json!({}));
    let tree = call!("folders_tree", json!({}));
    assert_eq!(tree["folders"][0]["categoryId"], cat["id"]);
    let canvas = call!("canvas_create", json!({"name":"Board","clipIds":[id]}));
    call!("canvases_list", json!({}));
    call!("canvas_get", json!({"id":canvas["id"]}));
    call!("canvas_save", json!({"canvas":canvas,"expectedRevision":1}));
    call!("canvas_rename", json!({"id":canvas["id"],"name":"Updated"}));
    call!("canvas_delete", json!({"id":canvas["id"]}));
    let mut view = json!({"kind":"clips","name":"Cards","layout":"cards","status":"all","sort":"new","group":"none","flag":null,"tag":null,"hide":[],"pictures":true});
    let a = call!("view_save", json!({"view":view}));
    view["name"] = json!("Cards 2");
    let b = call!("view_save", json!({"view":view}));
    let listed = call!("views_list", json!({"kind":"clips"}));
    assert_eq!(listed[5]["id"], a["id"]);
    let mut ids: Vec<Value> = listed.as_array().unwrap().iter().map(|v| v["id"].clone()).collect();
    ids.reverse();
    assert_eq!(call!("views_order", json!({"kind":"clips","ids":ids}))[0]["id"], b["id"]);
    call!("layout_set", json!({"layout":{"panes":[]}}));
    call!("layout_get", json!({}));
    call!("view_delete", json!({"id":b["id"]}));
    let kept = call!("search_save", json!({"text":"tag:research plans","scope":"clips"}));
    call!("search_save", json!({"text":"is:unread","scope":"articles"}));
    call!("searches_list", json!({}));
    call!("search_delete", json!({"id":kept[0]["id"]}));
    call!("category_rename", json!({"id":cat["id"],"name":"Plans"}));
    let clear = call!("learning_clear", json!({}));
    call!("learning_undo", json!({"token":clear["undo"]["token"]}));
    let reset = call!("learning_reset", json!({}));
    call!("learning_undo", json!({"token":reset["undo"]["token"]}));
    call!("category_delete", json!({"id":cat["id"]}));
    let image = call!(
        "clip_picture_add",
        json!({"id":id,"name":"image.png","data":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII="})
    );
    call!(
        "clip_picture_save_copy",
        json!({"id":id,"target":image["target"],"path":temp.path().join("sample.png")})
    );
    std::fs::remove_file(
        temp.path()
            .join("notes/clips/Notes")
            .join(image["target"].as_str().unwrap()),
    )
    .unwrap();
    call!("clip_from_address",json!({"title":"A page","markdown":"Page body","properties":{"source":"https://example.org/page"}}));
    let plain = clip(&s, "clip_get", &json!({"id":id})).unwrap();
    answers["clip_pictures_get"] = tauri::async_runtime::block_on(keep_pictures::get(s.clone(), json!({"id":id,"expectedRevision":plain["revision"]}))).unwrap();
    call!("feed_follow",json!({"url":"https://example.org/follow","title":"Follow","enabled":false}));
    let sub = s
        .subscriptions
        .lock()
        .unwrap()
        .add(&clipperfeed_core::AddSubscriptionInput {
            feed_url: "https://example.org/rss".into(),
            title: Some("Example".into()),
            ..Default::default()
        })
        .unwrap();
    db(&s).unwrap().execute("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<20000)
 INSERT INTO feed_entries(id,subscription_id,entry_id,permalink,title,published_at,read,fetched_at,content,authors) SELECT 'id'||i,?1,'e'||i,'https://example.org/'||i,'Example '||i,i,0,i,'Hello','[]' FROM n",[&sub.id]).unwrap();
    let query = json!({"scope":{"kind":"all"}});
    let start = Instant::now();
    let first = call!("articles_page", json!({"query":query,"limit":30}));
    let next = call!(
        "articles_page",
        json!({"query":query,"limit":30,"cursor":first["nextCursor"]})
    );
    println!("20000 articles, two pages of 30: {:?}", start.elapsed());
    assert_eq!(next["total"], 20000);
    assert_eq!(next["items"][0]["id"], "id19970");
    assert!(data(
        &s,
        "articles_page",
        &json!({"query":{"sort":"old"},"cursor":first["nextCursor"]})
    )
    .is_err());
    call!("articles_groups", json!({"query":query,"by":"feed"}));
    call!("article_get", json!({"id":"id1"}));
    let filed = call!("article_clip", json!({"id":"id1"}));
    call!("article_clip_undo", json!({"token":filed["undo"]["token"]}));
    call!(
        "article_flag",
        json!({"id":"id1","flag":"starred","on":true})
    );
    call!("articles_mark", json!({"ids":["id1"],"read":true}));
    let marked = call!("articles_mark_all", json!({"scope":{"kind":"starred"}}));
    assert_eq!(marked["changed"], 0);
    let marked = call!("articles_mark_all", json!({"scope":{"kind":"all"}}));
    call!(
        "articles_mark_undo",
        json!({"token":marked["undo"]["token"]})
    );
    call!("feeds_list", json!({}));
    let opml = temp.path().join("feeds.opml");
    call!("opml_export", json!({"path":opml}));
    call!("opml_preview", json!({"path":opml}));
    call!("opml_import", json!({"path":opml}));
    call!("feeds_counts", json!({}));
    call!(
        "feed_change",
        json!({"id":sub.id,"change":{"suggestFirst":true}})
    );
    let removed = call!("feed_unfollow", json!({"id":sub.id}));
    let restored = call!(
        "feed_unfollow_undo",
        json!({"token":removed["undo"]["token"]})
    );
    assert_eq!(restored["total"], 20000);
    let home = call!("home_overview", json!({}));
    assert_eq!(home["continueReading"][0]["progress"], 40.0);
    let next = &home["readNext"]["article"]["id"];
    assert!(next.is_string());
    let plan = call!("home_plan", json!({"minutes":15}));
    assert!(plan["articles"].as_array().unwrap().len() <= 5);
    call!("home_skip", json!({"articleId":next}));
    assert_ne!(&data(&s,"home_overview",&json!({})).unwrap()["readNext"]["article"]["id"], next);
    call!("search_words", json!({}));
    call!("search_page", json!({"text":"is:starred"}));
    assert_eq!(call!("search_page", json!({"text":"example 19999"}))["articles"], 1);
    db(&s).unwrap().execute("UPDATE feed_entries SET title='Changed' WHERE id='id19999'", []).unwrap();
    assert_eq!(call!("search_page", json!({"text":"example 19999"}))["articles"], 0);
    call!("switcher_find", json!({"text":"Sample"}));
    call!("clips_move_to", json!({"ids":[id],"folder":""}));
    let del = call!("clips_remove", json!({"ids":[id]}));
    call!("clips_remove_undo", json!({"token":del["undo"]["token"]}));
    call!("folder_add", json!({"path":"Archive"}));
    call!("folder_move", json!({"path":"Notes","parent":"Archive"}));
    call!("folder_move", json!({"path":"Archive/Notes","parent":""}));
    let removed = call!("folder_delete", json!({"path":"Notes"}));
    call!(
        "clips_remove_undo",
        json!({"token":removed["undo"]["token"]})
    );
    let base = tempfile::tempdir().unwrap();
    let catalog = Catalog::open(base.path()).unwrap();
    answers["app_settings_set"] = crate::catalog::app_settings(
        &catalog,
        "app_settings_set",
        &json!({"change":{"pictures":false}}),
        false,
        Ok,
    )
    .unwrap();
    answers["app_settings_get"] =
        crate::catalog::app_settings(&catalog, "app_settings_get", &json!({}), false, Ok).unwrap();
    assert_eq!(answers["app_settings_get"]["pictures"], false);
    let vault = |cmd: &str, args: Value| crate::catalog::vault_record(&catalog, cmd, args).unwrap();
    let path = base.path().join("first");
    answers["vault_create"] = vault("vault_create", json!({"name":"One","path":path}));
    let original = &answers["vault_create"]["vault"]["id"].clone();
    let copy = base.path().join("copy");
    std::fs::create_dir_all(copy.join(".clipperfeed")).unwrap();
    std::fs::copy(
        path.join(".clipperfeed/vault.json"),
        copy.join(".clipperfeed/vault.json"),
    )
    .unwrap();
    answers["vault_scan"] = vault("vault_scan", json!({"path":copy}));
    assert_eq!(answers["vault_scan"]["knownAs"], *original);
    answers["vault_add"] = vault(
        "vault_add",
        json!({"path":copy,"name":"Two","duplicate":"copied"}),
    );
    assert_ne!(answers["vault_add"]["id"], *original);
    answers["vault_rename"] = vault("vault_rename", json!({"vaultId":original,"name":"Renamed"}));
    answers["vault_remove"] = vault("vault_remove", json!({"vaultId":original}));
    answers["vault_remove_undo"] =
        vault("vault_remove_undo", answers["vault_remove"]["undo"].clone());
    answers["vaults_list"] = json!(crate::catalog::summaries(&catalog).unwrap());
    answers["session_get"] = crate::catalog::session(&catalog).unwrap();
    let access = crate::agents::AgentAccess::default();
    let agent = |cmd: &str, r: Value| {
        tauri::async_runtime::block_on(crate::agents::window::service(&access, &catalog, cmd, &r))
            .unwrap()
    };
    answers["agents_get"] = agent("agents_get", json!({}));
    answers["agents_set"] = agent("agents_set", json!({"port":43118}));
    let mut key = agent(
        "agent_key_add",
        json!({"name":"Test","acts":["search"],"vaults":[original]}),
    );
    assert!(key["secret"].is_string());
    key["secret"] = json!("redacted");
    let kid = key["key"]["id"].clone();
    answers["agent_key_add"] = key;
    answers["agent_key_change"] =
        agent("agent_key_change", json!({"id":kid,"acts":["read_clips"]}));
    answers["agent_key_remove"] = agent("agent_key_remove", json!({"id":kid}));
    answers["agent_key_remove_undo"] = agent(
        "agent_key_remove_undo",
        answers["agent_key_remove"]["undo"].clone(),
    );
    if let Some(path) = std::env::var_os("CF_HUB_ANSWERS") {
        std::fs::write(path, serde_json::to_vec_pretty(&answers).unwrap()).unwrap();
    }
}

// ------------------------------------------------- keep pictures in the vault

use crate::library::keep_pictures::{self, fixture};
use std::sync::atomic::Ordering::SeqCst;

/// A vault with the "Keep pictures in the vault" setting as asked.
fn keeping(keep: bool) -> (tempfile::TempDir, AppState) {
    let temp = tempfile::tempdir().unwrap();
    let s = crate::build_state(
        temp.path().join("vault.db"),
        Some(temp.path().join("config.json")),
    )
    .unwrap();
    s.vault
        .lock()
        .unwrap()
        .choose_vault(&temp.path().join("notes"), None)
        .unwrap();
    records(&s, "vault_settings_set", &json!({"change":{"keepPictures":keep}})).unwrap();
    (temp, s)
}
fn web_clip(s: &AppState, markdown: &str) -> String {
    let made = create(s, "Pictures".into(), Some("Work".into()), markdown.into(), "https://example.org/page".into(), Default::default()).unwrap();
    made["id"].as_str().unwrap().to_owned()
}
fn code(error: ClipError) -> Value {
    serde_json::to_value(error).unwrap()["code"].take()
}
fn files(temp: &tempfile::TempDir) -> usize {
    std::fs::read_dir(temp.path().join("notes/clips/Work")).unwrap().count()
}

#[tokio::test]
async fn web_pictures_stay_on_the_web_when_the_vault_does_not_keep_them() {
    let (temp, s) = keeping(false);
    let (web, hits) = fixture::serve();
    let body = format!("Text ![one]({web}/good.png)");
    let id = web_clip(&s, &body);
    assert!(keep_pictures::keep(s.clone(), id.clone()).await.is_none());
    let got = clip(&s, "clip_get", &json!({"id":id})).unwrap();
    assert_eq!(got["markdown"].as_str().unwrap().trim(), body);
    assert_eq!(got["attachments"][0]["remote"], true);
    assert_eq!((hits.load(SeqCst), files(&temp)), (0, 1));
}

#[tokio::test]
async fn kept_pictures_are_saved_beside_the_clip_and_the_text_points_at_them() {
    let (temp, s) = keeping(true);
    let (web, hits) = fixture::serve();
    let id = web_clip(&s, &format!("Start ![one]({web}/good.png) and ![again](<{web}/good.png> \"title\") then ![broken]({web}/page) and [a link]({web}/good-link) end"));
    keep_pictures::keep(s.clone(), id.clone()).await.unwrap();
    let got = clip(&s, "clip_get", &json!({"id":id})).unwrap();
    let text = got["markdown"].as_str().unwrap();
    let kept = &got["attachments"][0];
    let target = kept["target"].as_str().unwrap();
    assert!(target.ends_with(".png") && !target.contains('/'), "{target}");
    assert_eq!(text.trim(), format!("Start ![one]({target}) and ![again](<{target}> \"title\") then ![broken]({web}/page) and [a link]({web}/good-link) end"));
    assert!(kept.get("remote").is_none() && got["attachments"][1].get("remote").is_none(), "{got}");
    assert_eq!(kept["sizeBytes"], fixture::PNG.len());
    assert_eq!(got["attachments"][1]["target"], target);
    assert_eq!(got["attachments"][2], json!({"target":format!("{web}/page"),"sizeBytes":0,"url":picture_url(Some(&format!("clip:{web}/page"))),"remote":true}));
    assert_eq!(std::fs::read(temp.path().join("notes/clips/Work").join(target)).unwrap(), fixture::PNG);
    // In a vault that is not encrypted the copy is a plain file (the scan the encrypted test relies on sees it).
    assert!(fixture::holds(temp.path(), fixture::CANARY));
    // The picture used twice was asked for and stored once; the link was never asked for.
    assert_eq!((hits.load(SeqCst), files(&temp)), (2, 2));
    // Nothing is left to bring in.
    assert!(keep_pictures::keep(s.clone(), id).await.is_none());
    assert_eq!(files(&temp), 2);
}

#[tokio::test]
async fn a_clip_that_changed_or_a_session_that_ended_is_left_alone() {
    let (temp, s) = keeping(true);
    let (web, _) = fixture::serve();
    let id = web_clip(&s, &format!("Old text ![one]({web}/good.png)"));
    let fetched = keep_pictures::fetch(&s, &id).await.unwrap();
    let now = clip(&s, "clip_get", &json!({"id":id})).unwrap();
    let newer = format!("Newer text ![one]({web}/good.png)");
    clip(&s, "clip_save", &json!({"id":id,"expectedRevision":now["revision"],"markdown":newer})).unwrap();
    assert!(keep_pictures::store(&s, fetched).is_none());
    let text = |s: &AppState| clip(s, "clip_get", &json!({"id":id})).unwrap()["markdown"].as_str().unwrap().trim().to_owned();
    assert_eq!((text(&s), files(&temp)), (newer.clone(), 1));
    // Fetched for the text as it is now, but the vault was locked or closed before the write.
    let fetched = keep_pictures::fetch(&s, &id).await.unwrap();
    s.feed.stop.cancel();
    assert!(keep_pictures::store(&s, fetched).is_none());
    assert!(keep_pictures::fetch(&s, &id).await.is_none());
    assert_eq!((text(&s), files(&temp)), (newer, 1));
}

#[test]
fn a_clip_sent_by_the_browser_gets_its_pictures_kept_after_the_save() {
    let (temp, s) = keeping(true);
    let (web, _) = fixture::serve();
    let saved = crate::hub_pipe::dispatch_local(&s, "clip.save", json!({
        "requestId": "keep-1", "mode": "page", "title": "From the browser",
        "url": "https://example.com/clip", "capturedAt": "2026-12-12T14:00:00+03:00",
        "targetFolder": "Work", "markdown": format!("Sent ![one]({web}/good.png)")
    })).ok().unwrap();
    assert_eq!(saved["payload"]["ok"], true, "{saved}");
    let id = saved["payload"]["itemId"].clone();
    let got = (0..100).find_map(|_| {
        std::thread::sleep(std::time::Duration::from_millis(100));
        Some(clip(&s, "clip_get", &json!({"id":id})).unwrap()).filter(|got| !got["markdown"].as_str().unwrap().contains(&web))
    }).expect("the pictures are brought in after the save");
    assert!(got["attachments"][0].get("remote").is_none(), "{got}");
    assert_eq!(files(&temp), 2);
    let undo = crate::hub_pipe::dispatch_local(&s, "clip.undo", json!({"requestId":"u","opId":"keep-1"})).unwrap();
    assert_eq!(undo["payload"]["state"], "removed");
    assert!(clip(&s, "clip_get", &json!({"id":id})).is_err());
}

#[tokio::test]
async fn unavailable_and_oversized_pictures_stay_remote_and_requests_are_bounded() {
    let (temp, s) = keeping(true);
    let (web, hits) = fixture::serve();
    let dead = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let mut body = format!("![dead](http://{dead}/a) ![big]({web}/huge) ");
    for n in 0..42 {
        body.push_str(&format!("![small]({web}/good{n}) "));
    }
    let id = web_clip(&s, &body);
    keep_pictures::keep(s.clone(), id.clone()).await.unwrap();
    let got = clip(&s, "clip_get", &json!({"id":id})).unwrap();
    let text = got["markdown"].as_str().unwrap();
    assert!(text.trim_start().starts_with(&format!("![dead](http://{dead}/a) ![big]({web}/huge) ")));
    assert!(text.contains("/good38)"));
    assert_eq!((hits.load(SeqCst), files(&temp)), (39, 39));
}

#[tokio::test]
async fn lock_or_edit_while_the_server_is_still_sending() {
    use tokio::io::AsyncWriteExt;
    for lock in [false, true] {
        let (temp, s) = keeping(true);
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let body = format!("![pending](http://{}/good)", server.local_addr().unwrap());
        let id = web_clip(&s, &body);
        let task = tokio::spawn(keep_pictures::keep(s.clone(), id.clone()));
        let (mut peer, _) = tokio::time::timeout(Duration::from_secs(10), server.accept()).await.unwrap().unwrap();
        peer.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", fixture::PNG.len()).as_bytes()).await.unwrap();
        if lock {
            s.feed.stop.cancel();
        } else {
            let doc = clip(&s, "clip_get", &json!({"id":id})).unwrap();
            clip(&s, "clip_save", &json!({"id":id,"expectedRevision":doc["revision"],"markdown":"Edited"})).unwrap();
            peer.write_all(fixture::PNG).await.unwrap();
        }
        assert!(tokio::time::timeout(Duration::from_secs(5), task).await.unwrap().unwrap().is_none());
        assert_eq!(files(&temp), 1);
        let doc = clip(&s, "clip_get", &json!({"id":id})).unwrap();
        assert_eq!(doc["markdown"].as_str().unwrap().trim(), if lock { &body } else { "Edited" });
    }
}

#[test]
fn pictures_are_kept_unless_the_person_chose_otherwise() {
    let temp = tempfile::tempdir().unwrap();
    let s = crate::build_state(temp.path().join("vault.db"), Some(temp.path().join("config.json"))).unwrap();
    s.vault.lock().unwrap().choose_vault(&temp.path().join("notes"), None).unwrap();
    let keeps = |s: &AppState| settings(s).unwrap()["keepPictures"].clone();
    assert_eq!(keeps(&s), true);
    // Another setting is saved: the vault still has no choice of its own about pictures.
    records(&s, "vault_settings_set", &json!({"change":{"defaultFolder":"Work"}})).unwrap();
    assert!(list(&s, "settings").unwrap()[0].get("keepPictures").is_none());
    assert_eq!(keeps(&s), true);
    // The person's own "off" is stored and stays, whatever is saved after it.
    records(&s, "vault_settings_set", &json!({"change":{"keepPictures":false}})).unwrap();
    records(&s, "vault_settings_set", &json!({"change":{"defaultFolder":""}})).unwrap();
    assert_eq!(list(&s, "settings").unwrap()[0]["keepPictures"], false);
    assert_eq!(keeps(&s), false);
    // A vault from before, whose stored settings say "off": it is kept as it is.
    remove(&s, "settings", "settings").unwrap();
    put(&s, "settings", json!({"id":"settings","defaultFolder":"","keepPictures":false})).unwrap();
    assert_eq!(keeps(&s), false);
}

/// A Medium picture as the extension writes it now, as 0.1.0 wrote it (a link named after the file),
/// and as other tools escape it: the list, the fetch and the rewrite agree on each.
#[tokio::test]
async fn pictures_are_found_asked_for_and_replaced_however_their_address_is_written() {
    let (_temp, s) = keeping(false);
    let (web, _, seen) = fixture::serve_seen();
    let m = format!("{web}/v2/resize:fit:1400/format:webp/good");
    let body = [
        format!("![]({m}/1*Ab_C-d3.png)"),
        "*Image: [Lab](https://lab.example/news)*".into(),
        format!("![two]({m}/0*a\\(b\\)_c.png \"t\")"),
        format!("![]({m}/1*a%28b%29_c.png)"),
        format!("![](<{m}/1\\*q\\_r.png?q=20&amp;w=3>)"),
        format!("![]({m}/1%2AAb_C.png)"),
        format!("  [1\\*old(x)\\_y.jpeg]({m}/1*old\\(x\\)_y.jpeg)"),
        format!("See [z.png]({m}/z.png) in the text."),
    ].join("\n\n");
    let addresses = ["/1*Ab_C-d3.png", "/0*a(b)_c.png", "/1*a%28b%29_c.png", "/1*q_r.png?q=20&w=3", "/1%2AAb_C.png", "/1*old(x)_y.jpeg"];
    let id = web_clip(&s, &body);
    let before = clip(&s, "clip_get", &json!({"id":id})).unwrap();
    let listed: Vec<_> = before["attachments"].as_array().unwrap().iter().map(|a| a["target"].as_str().unwrap().to_owned()).collect();
    assert_eq!(listed, addresses.map(|a| format!("{m}{a}")));
    assert_eq!(before["attachments"][1]["url"], picture_url(Some(&format!("clip:{m}/0*a(b)_c.png"))));
    let done = keep_pictures::get(s.clone(), json!({"id":id,"expectedRevision":before["revision"]})).await.unwrap();
    assert_eq!((&done["kept"], &done["failed"], &done["left"]), (&json!(6), &json!(0), &json!(0)), "{done}");
    let asked = seen.lock().unwrap().clone();
    let path = m.strip_prefix(&web).unwrap();
    assert_eq!(asked, addresses.map(|a| format!("{path}{a}")));
    let after = clip(&s, "clip_get", &json!({"id":id})).unwrap();
    let t: Vec<_> = after["attachments"].as_array().unwrap().iter().map(|a| a["target"].as_str().unwrap()).collect();
    assert!(after["attachments"].as_array().unwrap().iter().all(|a| a["remote"].is_null()), "{after}");
    assert_eq!(after["markdown"].as_str().unwrap().trim(), [
        format!("![]({})", t[0]),
        "*Image: [Lab](https://lab.example/news)*".into(),
        format!("![two]({} \"t\")", t[1]),
        format!("![]({})", t[2]),
        format!("![](<{}>)", t[3]),
        format!("![]({})", t[4]),
        format!("  ![]({})", t[5]),
        format!("See [z.png]({m}/z.png) in the text."),
    ].join("\n\n"));
}

#[tokio::test]
async fn get_pictures_brings_them_in_whatever_the_vault_setting_and_says_what_happened() {
    let (temp, s) = keeping(false);
    let (web, hits) = fixture::serve();
    let get = |s: &AppState, id: &str, revision: &Value| keep_pictures::get(s.clone(), json!({"id":id,"expectedRevision":revision}));
    let read = |s: &AppState, id: &str| clip(s, "clip_get", &json!({"id":id})).unwrap();
    let id = web_clip(&s, &format!("![one]({web}/good.png) ![again]({web}/good.png) ![broken]({web}/page) [a link]({web}/good-link)"));
    let before = read(&s, &id);
    // Not the clip the window shows: nothing is asked for and nothing changes.
    let stale = json!({"sizeBytes":1,"modifiedMs":1,"contentHash":"old"});
    assert_eq!(code(get(&s, &id, &stale).await.unwrap_err()), "conflict");
    assert_eq!(hits.load(SeqCst), 0);
    let done = get(&s, &id, &before["revision"]).await.unwrap();
    assert_eq!((&done["kept"], &done["failed"], &done["left"]), (&json!(1), &json!(1), &json!(0)), "{done}");
    let after = read(&s, &id);
    assert_eq!(done["revision"], after["revision"]);
    let target = after["attachments"][0]["target"].as_str().unwrap();
    assert_eq!(after["markdown"].as_str().unwrap().trim(), format!("![one]({target}) ![again]({target}) ![broken]({web}/page) [a link]({web}/good-link)"));
    assert_eq!(std::fs::read(temp.path().join("notes/clips/Work").join(target)).unwrap(), fixture::PNG);
    assert_eq!((hits.load(SeqCst), files(&temp)), (2, 2));
    // Asked again: the one that could not be fetched is still the only one left, and the clip is not written.
    let again = get(&s, &id, &after["revision"]).await.unwrap();
    assert_eq!(again, json!({"kept":0,"failed":1,"left":0,"revision":after["revision"]}));
    assert_eq!(read(&s, &id)["revision"], after["revision"]);
    // Nothing on the web in the text: nothing to get.
    let plain = web_clip(&s, "No pictures here.");
    let revision = read(&s, &plain)["revision"].clone();
    assert_eq!(get(&s, &plain, &revision).await.unwrap(), json!({"kept":0,"failed":0,"left":0,"revision":revision}));
    // A note the app did not make is never changed.
    std::fs::write(temp.path().join("notes/Journal.md"), format!("![mine]({web}/good.png)")).unwrap();
    s.library.vault_changed();
    let other = data(&s, "other_notes", &json!({})).unwrap()[0]["id"].as_str().unwrap().to_owned();
    assert_eq!(code(get(&s, &other, &json!(null)).await.unwrap_err()), "vault_read_only");
    assert_eq!(code(get(&s, "no-such-clip", &json!(null)).await.unwrap_err()), "not_found");
    // "Pictures" switched off for the whole app: no web picture is fetched, by this way either.
    let late = web_clip(&s, &format!("![late]({web}/good-late.png)"));
    let revision = read(&s, &late)["revision"].clone();
    let mut prefs = s.library.store.preferences().unwrap();
    prefs.pictures = false;
    s.library.store.save_preferences(&prefs).unwrap();
    let asked = hits.load(SeqCst);
    assert_eq!(code(get(&s, &late, &revision).await.unwrap_err()), "unsupported");
    assert!(crate::library::clip_picture(&s, &format!("{web}/good-late.png"), false).await.is_none());
    assert_eq!(hits.load(SeqCst), asked);
    prefs.pictures = true;
    s.library.store.save_preferences(&prefs).unwrap();
    // The vault closed while the pictures were on their way: nothing is written.
    s.feed.stop.cancel();
    assert_eq!(code(get(&s, &late, &revision).await.unwrap_err()), "vault_changed");
    assert_eq!(files(&temp), 4);
}

#[tokio::test]
async fn get_pictures_leaves_a_clip_alone_that_was_edited_while_they_were_fetched() {
    use tokio::io::AsyncWriteExt;
    let (temp, s) = keeping(false);
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let id = web_clip(&s, &format!("![pending](http://{}/good)", server.local_addr().unwrap()));
    let doc = clip(&s, "clip_get", &json!({"id":id})).unwrap();
    let task = tokio::spawn(keep_pictures::get(s.clone(), json!({"id":id,"expectedRevision":doc["revision"]})));
    let (mut peer, _) = tokio::time::timeout(Duration::from_secs(10), server.accept()).await.unwrap().unwrap();
    clip(&s, "clip_save", &json!({"id":id,"expectedRevision":doc["revision"],"markdown":"Edited"})).unwrap();
    peer.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", fixture::PNG.len()).as_bytes()).await.unwrap();
    peer.write_all(fixture::PNG).await.unwrap();
    let answer = tokio::time::timeout(Duration::from_secs(5), task).await.unwrap().unwrap();
    assert_eq!(code(answer.unwrap_err()), "conflict");
    assert_eq!(clip(&s, "clip_get", &json!({"id":id})).unwrap()["markdown"].as_str().unwrap().trim(), "Edited");
    assert_eq!(files(&temp), 1);
}

#[test]
fn regression_reading_authority() {
    let (_dir, s) = keeping(false);
    s.classifier.lock().unwrap().set_activity_retention(true).unwrap();
    assert_eq!(settings(&s).unwrap()["learnFromReading"], true);
    records(
        &s,
        "vault_settings_set",
        &json!({"change":{"learnFromReading":false}}),
    )
    .unwrap();
    assert!(list(&s, "settings").unwrap()[0].get("learnFromReading").is_none());
}

#[test]
fn regression_view_gap() {
    let (_dir, s) = keeping(false);
    let save = |name: &str| records(&s, "view_save", &json!({"view":{"kind":"clips","name":name}})).unwrap();
    let a = save("a");
    let b = save("b");
    records(&s, "view_delete", &a).unwrap();
    assert!(save("c")["order"].as_u64() > b["order"].as_u64());
}

#[test]
fn regression_dated_rename() {
    let (_dir, s) = keeping(false);
    let id = web_clip(&s, "body");
    let doc = clip(&s, "clip_get", &json!({"id":id})).unwrap();
    let saved=clip(&s,"clip_save",&json!({"id":id,"expectedRevision":doc["revision"],"markdown":"updated","properties":{"title":"CON"}})).unwrap();
    assert!(saved["relativePath"]
        .as_str()
        .unwrap()
        .to_lowercase()
        .ends_with("-con.md"));
    assert_eq!(saved["revision"], clip(&s, "clip_get", &doc).unwrap()["revision"]);
}

#[test]
fn regression_delete_retry() {
    let (dir, s) = keeping(false);
    let id = web_clip(&s, "body");
    let removed = bulk(&s, "clips_remove", &json!({"vaultId":"v","ids":[id]})).unwrap();
    let undo = || {
        bulk(
            &s,
            "clips_remove_undo",
            &json!({"vaultId":"v","token":removed["undo"]["token"]}),
        )
    };
    let work = dir.path().join("notes/clips/Work");
    std::fs::remove_dir(&work).unwrap();
    std::fs::write(&work, "blocked").unwrap();
    assert!(undo().is_err());
    std::fs::remove_file(work).unwrap();
    assert_eq!(undo().unwrap()["restored"], 1);
    assert!(undo().is_err());
}

#[test]
fn regression_category_readonly() {
    let (_dir, s) = keeping(false);
    let id = web_clip(&s, "body");
    let cat = categories(&s, "category_add", &json!({"name":"Old"})).unwrap();
    bulk(
        &s,
        "clips_set_category",
        &json!({"ids":[id],"categoryId":cat["id"]}),
    )
    .unwrap();
    let path = s.library.rows(&s.vault.lock().unwrap()).unwrap()[0]
        .item
        .path
        .clone();
    let perms = std::fs::metadata(&path).unwrap().permissions();
    let mut ro = perms.clone();
    ro.set_readonly(true);
    std::fs::set_permissions(&path, ro).unwrap();
    let rename = || categories(&s, "category_rename", &json!({"id":cat["id"],"name":"New"}));
    let result = rename();
    std::fs::set_permissions(path, perms).unwrap();
    assert!(result.is_err());
    assert_eq!(category_name(&s, &cat["id"]).unwrap().unwrap(), "Old");
    rename().unwrap();
    assert_eq!(
        clip(&s, "clip_get", &json!({"id":id})).unwrap()["properties"]["categoryId"],
        cat["id"]
    );
}

fn protected() -> (tempfile::TempDir, AppState) {
    let dir = tempfile::tempdir().unwrap();
    let catalog = Catalog::open(dir.path()).unwrap();
    let e = catalog.register(&dir.path().join("notes"), None).unwrap();
    // These tests exercise sealed files and SQLCipher, without passphrase setup.
    let key = vault_crypto::Vault::generate(e.vault_id.parse().unwrap()).unwrap();
    std::fs::write(e.path.join(".clipperfeed/vault.json"), key.info().json()).unwrap();
    let db = dir.path().join("vaults").join(&e.vault_id).join("vault.db");
    clipperfeed_core::storage::bind(&e.path, &db, Some(Arc::new(key)));
    let s = crate::build_state(db.clone(), Some(db.with_file_name("config.json"))).unwrap();
    (dir, s)
}

#[test]
fn draft_move_follows_the_clip_key() {
    for (_dir, s) in [keeping(false), protected()] {
        let id = web_clip(&s, "original");
        let marker = uuid::Uuid::new_v4().to_string();
        let req = json!({"id":id,"draft":"one","markdown":marker,"text":"edit","baseRevision":{"hash":"old"}});
        clip(&s, "draft_keep", &req).unwrap();
        let get = || clip(&s, "clip_get", &req).unwrap();
        let original = get()["draft"].clone();
        let db = db(&s).unwrap();
        let stored = || metadata(&s, "draft", &id).unwrap();
        let move_to = |folder: &str| move_clips(&s, std::slice::from_ref(&id), folder, |_| true).unwrap();
        for folder in ["Private", "Other"] {
            let v = s.vault.lock().unwrap();
            v.create_folder(folder).unwrap();
            let key = Arc::new(vault_crypto::Vault::generate(uuid::Uuid::new_v4()).unwrap());
            let (_, wrap) = key.wrap_recovery().unwrap();
            v.seal_folder(folder, key, &wrap, &wrap).unwrap();
        }
        db.execute_batch("CREATE TRIGGER reject_draft BEFORE UPDATE ON library_documents
            WHEN OLD.kind='draft' BEGIN SELECT RAISE(ABORT,'busy'); END;").unwrap();
        assert_eq!(move_to("Private").failed.len(), 1);
        assert_eq!(get()["folder"], "Work");
        assert!(stored()["markdown"] == marker);
        db.execute_batch("DROP TRIGGER reject_draft").unwrap();

        assert_eq!(move_to("Private").ids.len(), 1);
        assert!(stored()["sealed"].is_string() && !stored().to_string().contains(&marker));
        assert!(get()["draft"] == original);
        for suffix in ["", "-wal", "-journal"] {
            let path = s.feed.db_path.with_file_name(format!("vault.db{suffix}"));
            if path.exists() {
                assert!(!std::fs::read(path).unwrap().windows(marker.len()).any(|w| w == marker.as_bytes()));
            }
        }
        assert_eq!(move_to("Other").ids.len(), 1);
        s.vault.lock().unwrap().lock_folder("Private").unwrap();
        assert!(get()["draft"] == original);
        assert_eq!(move_to("Work").failed.len(), 1);
        assert!(stored()["sealed"].is_string());
        {
            let v = s.vault.lock().unwrap();
            move_with_draft(&s, &v, &id, "Work", |_| true, true, |_, _| true).unwrap();
            v.lock_folder("Other").unwrap();
            s.library.paths_changed(&v);
        }
        assert!(stored()["markdown"] == marker);
        assert!(get()["draft"] == original);
    }
}

#[test]
fn draft_move_requires_saving_new_pictures_and_rebases_shared_ones() {
    let (_dir, s) = keeping(false);
    let name = format!("{}.png", uuid::Uuid::new_v4());
    let picture = format!("![saved]({name})");
    let id = web_clip(&s, &picture);
    let get = || clip(&s, "clip_get", &json!({"id":id})).unwrap();
    let base = get()["revision"].clone();
    let extra = format!("{}.png", uuid::Uuid::new_v4());
    {
        let v = s.vault.lock().unwrap();
        v.save_attachment("Work", &name, fixture::PNG).unwrap();
        v.save_attachment("Work", &extra, fixture::PNG).unwrap();
        v.create_folder("Plain").unwrap();
        v.save_attachment("Plain", &name, b"different").unwrap();
        v.create_folder("Private").unwrap();
        let key = Arc::new(vault_crypto::Vault::generate(uuid::Uuid::new_v4()).unwrap());
        let (_, wrap) = key.wrap_recovery().unwrap();
        v.seal_folder("Private", key, &wrap, &wrap).unwrap();
        v.save_attachment("Private", &name, b"different").unwrap();
    }
    let keep = |body: &str| {
        clip(&s, "draft_keep", &json!({"id":id,"draft":"one","markdown":body,
            "text":format!("---\ntitle: \"{picture}\"\n---\n{body}"),"baseRevision":base})).unwrap();
    };
    let move_to = |folder: &str| move_clips(&s, std::slice::from_ref(&id), folder, |_| true).unwrap();
    keep(&format!("![new]({extra})"));
    for folder in ["Plain", "Private"] {
        let result = move_to(folder);
        assert_eq!(result.failed.len(), 1);
        assert!(result.message.unwrap().contains("Save the draft"));
        assert_eq!(get()["folder"], "Work");
        assert_eq!(get()["draft"]["baseRevision"], base);
    }
    let refused = bulk(&s, "clips_move_to", &json!({"vaultId":"one","ids":[id],"folder":"Private"})).unwrap();
    assert_eq!(refused["failed"], json!([{"id":id,"code":"draft_needs_save"}]));
    keep("image removed");
    assert_eq!(move_to("Plain").failed.len(), 1);
    assert_eq!(get()["draft"]["baseRevision"], base);
    assert_eq!(get()["revision"], base);
    keep(&format!("edit {picture}"));
    #[cfg(windows)]
    {
        let path = _dir.path().join("notes/clips/Work").join(&name);
        let held = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        assert_eq!(move_to("Private").failed.len(), 1);
        drop(held);
        assert_eq!(get()["folder"], "Work");
        assert_eq!(get()["draft"]["markdown"], format!("edit {picture}"));
        assert_eq!(get()["revision"], base);
        assert_eq!(std::fs::read(path).unwrap(), fixture::PNG);
    }
    let before = files(&_dir);
    assert_eq!(move_to("Plain").failed.len(), 1);
    assert_eq!(files(&_dir), before);
    assert_eq!(get()["revision"], base);
    let db = db(&s).unwrap();
    db.execute_batch("CREATE TRIGGER interrupt BEFORE UPDATE ON library_documents
        WHEN OLD.kind='draft' AND json_extract(OLD.value,'$.moving') IS NOT NULL
        AND json_extract(NEW.value,'$.moving') IS NULL BEGIN SELECT RAISE(ABORT,'busy'); END;").unwrap();
    assert_eq!(move_to("Private").ids.len(), 1);
    assert!(metadata(&s,"draft",&id).unwrap()["moving"].is_string());
    db.execute_batch("DROP TRIGGER interrupt").unwrap();
    let doc = get();
    assert_ne!(doc["revision"], base);
    assert_eq!(doc["draft"]["baseRevision"], doc["revision"]);
    let moved = doc["markdown"].as_str().unwrap().trim();
    assert!(!moved.contains(&name));
    assert_eq!(doc["draft"]["markdown"], format!("edit {moved}"));
    assert_eq!(doc["draft"]["text"], format!("---\ntitle: \"{picture}\"\n---\nedit {moved}"));
    assert_eq!(doc["attachments"].as_array().unwrap().len(), 1);
    {
        let v = s.vault.lock().unwrap();
        let before = files(&_dir);
        db.execute_batch("CREATE TRIGGER interrupt BEFORE UPDATE ON library_documents
            WHEN OLD.kind='draft' AND json_extract(OLD.value,'$.moving') IS NOT NULL
            AND json_extract(NEW.value,'$.moving') IS NOT NULL BEGIN SELECT RAISE(ABORT,'busy'); END;").unwrap();
        assert!(matches!(move_with_draft(&s, &v, &id, "Work", |_| true, true, |_, _| true),
            Err(Error::DraftNeedsSave)));
        db.execute_batch("DROP TRIGGER interrupt").unwrap();
        assert_eq!(files(&_dir), before);
        assert!(metadata(&s,"draft",&id).unwrap()["moving"].is_null());
        assert_eq!(v.find_by_id(&id).unwrap().unwrap().path.parent().unwrap().file_name().unwrap(), "Private");
        move_with_draft(&s, &v, &id, "Work", |_| true, true, |_, _| true).unwrap();
        s.library.paths_changed(&v);
    }
    let back = get();
    assert_eq!(back["draft"]["baseRevision"], back["revision"]);
}

#[test]
fn draft_move_recovers_after_interruption_or_failed_publication() {
    let (_dir, s) = keeping(false);
    let id = web_clip(&s, "original");
    let req = json!({"id":id,"draft":"one","markdown":"unsaved"});
    clip(&s, "draft_keep", &req).unwrap();
    let db = db(&s).unwrap();
    let v = s.vault.lock().unwrap();
    v.create_folder("Private").unwrap();
    let key = Arc::new(vault_crypto::Vault::generate(uuid::Uuid::new_v4()).unwrap());
    let (_, wrap) = key.wrap_recovery().unwrap();
    v.seal_folder("Private", key, &wrap, &wrap).unwrap();
    let interrupt = "CREATE TRIGGER interrupt BEFORE UPDATE ON library_documents
        WHEN OLD.kind='draft' AND json_extract(OLD.value,'$.moving') IS NOT NULL
        BEGIN SELECT RAISE(ABORT,'busy'); END;";
    db.execute_batch(interrupt).unwrap();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let item = v.find_by_id(&id).unwrap().unwrap();
        let held = std::fs::OpenOptions::new().read(true).share_mode(3).open(&item.path).unwrap();
        assert!(move_with_draft(&s, &v, &id, "Private", |_| true, false, |_, _| true).is_err());
        drop(held);
        assert!(item.path.exists());
        assert!(metadata(&s,"draft",&id).unwrap()["moving"].is_string());
        db.execute_batch("DROP TRIGGER interrupt").unwrap();
        assert!(draft_move::current(&s, &v, &item).unwrap()["markdown"] == "unsaved");
        db.execute_batch(interrupt).unwrap();
    }
    move_with_draft(&s, &v, &id, "Private", |_| true, false, |_, _| true).unwrap();
    assert!(metadata(&s,"draft",&id).unwrap()["moving"].is_string());
    db.execute_batch("DROP TRIGGER interrupt").unwrap();
    s.library.paths_changed(&v);
    drop(v);
    assert!(clip(&s,"clip_get",&req).unwrap()["draft"]["markdown"] == "unsaved");
    assert!(metadata(&s,"draft",&id).unwrap()["moving"].is_null());
}

fn picture_moves((dir, s): (tempfile::TempDir, AppState), cmd: &str) {
    let name = format!("{}.png", uuid::Uuid::new_v4());
    let id = web_clip(&s, &format!("![x]({name})"));
    s.vault
        .lock()
        .unwrap()
        .save_attachment("Work", &name, fixture::PNG)
        .unwrap();
    let check = |folder: &str| {
        let doc = clip(&s, "clip_get", &json!({"id":id})).unwrap();
        assert_eq!(doc["folder"], folder);
        assert_eq!(doc["attachments"][0]["sizeBytes"], fixture::PNG.len());
    };
    check("Work");
    let answer = data(
        &s,
        cmd,
        &json!({"vaultId":"one","ids":[id],"path":"Work","name":"Next","folder":"Next","parent":"Next"}),
    )
    .unwrap();
    check(match cmd {
        "folder_delete" => "Inbox",
        "folder_move" => "Next/Work",
        _ => "Next",
    });
    if cmd != "clips_move_to" {
        assert!(!dir.path().join("notes/clips/Work").exists())
    }
    bulk(
        &s,
        "clips_remove_undo",
        &json!({"vaultId":"one","token":answer["undo"]["token"]}),
    )
    .unwrap();
    check("Work");
}

#[test]
fn regression_move_undo_uses_the_writer_source_and_checks_both_keys() {
    let (_dir, s) = keeping(false);
    let id = web_clip(&s, "Sample");
    let protect = |folder: &str| {
        let key = Arc::new(vault_crypto::Vault::generate(uuid::Uuid::new_v4()).unwrap());
        let (_, wrap) = key.wrap_recovery().unwrap();
        s.vault.lock().unwrap().seal_folder(folder, key, &wrap, &wrap).unwrap();
    };
    {
        let vault = s.vault.lock().unwrap();
        vault.create_folder("Private").unwrap();
        vault.create_folder("Actual").unwrap();
    }
    protect("Private");
    {
        let vault = s.vault.lock().unwrap();
        let rows = s.library.rows(&vault).unwrap();
        assert!(rows.iter().any(|r| r.id == id && r.folder.as_deref() == Some("Work")));
        vault.move_clip(&id, "Actual").unwrap();
    }
    let enter = || bulk(&s, "clips_move_to", &json!({"vaultId":"one","ids":[id],"folder":"Private"})).unwrap();
    let undo = |m: Value| bulk(&s, "clips_remove_undo", &json!({"vaultId":"one","token":m["undo"]["token"]}));
    assert_eq!(undo(enter()).unwrap()["restored"], 1);
    assert_eq!(clip(&s, "clip_get", &json!({"id":id})).unwrap()["folder"], "Actual");
    let moved = enter();
    protect("Actual");
    assert!(undo(moved).is_err());
    assert_eq!(clip(&s, "clip_get", &json!({"id":id})).unwrap()["folder"], "Private");
}

#[test]
fn regression_move_undo_refuses_a_second_move_despite_cached_destination() {
    let (_dir, s) = keeping(false);
    let id = web_clip(&s, "Sample");
    let moved = bulk(&s, "clips_move_to", &json!({"vaultId":"one","ids":[id],"folder":"Next"})).unwrap();
    {
        let vault = s.vault.lock().unwrap();
        s.library.rows(&vault).unwrap();
        vault.move_clip(&id, "Elsewhere").unwrap();
    }
    let undo = json!({"vaultId":"one","token":moved["undo"]["token"]});
    assert!(bulk(&s, "clips_remove_undo", &undo).is_err());
}

#[test]
fn regression_move_out_requires_confirmation_and_undo_remembers_entry() {
    let (_dir, s) = keeping(false);
    let id = web_clip(&s, "Sample");
    let key = Arc::new(vault_crypto::Vault::generate(uuid::Uuid::new_v4()).unwrap());
    let (_, wrap) = key.wrap_recovery().unwrap();
    {
        let vault = s.vault.lock().unwrap();
        vault.create_folder("Private/Sub").unwrap();
        vault.seal_folder("Private", key, &wrap, &wrap).unwrap();
    }
    let enter = || bulk(&s, "clips_move_to", &json!({"vaultId":"one","ids":[id],"folder":"Private/Sub"})).unwrap();
    let draft = json!({"id":id,"draft":"one","markdown":"unsaved"});
    clip(&s, "draft_keep", &draft).unwrap();
    let into = enter();
    assert_eq!(into["moved"], json!([id]));
    let mut out = json!({"vaultId":"one","ids":[id],"folder":"Work"});
    assert_eq!(bulk(&s, "clips_move_to", &out).unwrap()["moved"], json!([]));
    out["confirmedFrom"] = json!({(id.clone()):"Private"});
    assert_eq!(bulk(&s, "clips_move_to", &out).unwrap()["moved"], json!([]));
    let undo = json!({"vaultId":"one","token":into["undo"]["token"]});
    assert_eq!(bulk(&s, "clips_remove_undo", &undo).unwrap()["restored"], 1);
    assert_eq!(clip(&s, "clip_get", &json!({"id":id})).unwrap()["folder"], "Work");
    assert_eq!(clip(&s, "clip_get", &draft).unwrap()["draft"]["markdown"], "unsaved");
    assert_eq!(enter()["moved"], json!([id]));
    out["confirmedFrom"] = json!({(id.clone()):"Private/Sub"});
    assert_eq!(bulk(&s, "clips_move_to", &out).unwrap()["moved"], json!([id]));
    assert_eq!(clip(&s, "clip_get", &draft).unwrap()["draft"]["markdown"], "unsaved");
}

#[test]
fn regression_move_pictures() {
    picture_moves(keeping(false), "clips_move_to");
}
#[test]
fn regression_folder_pictures() {
    for cmd in ["folder_rename", "folder_move", "folder_delete"] {
        picture_moves(keeping(false), cmd);
        picture_moves(protected(), cmd);
    }
}
#[test]
fn regression_encrypted_picture() {
    picture_moves(protected(), "clips_move_to");
}

#[test]
fn regression_reuse_path() {
    let (_dir, s) = protected();
    let id = web_clip(&s, "first");
    let rows = || s.library.rows(&s.vault.lock().unwrap()).unwrap();
    assert_eq!(rows().len(), 1);
    assert_eq!(move_clips(&s, &[id], "Next", |_| true).unwrap().ids.len(), 1);
    let second = web_clip(&s, "second");
    assert_eq!(rows().len(), 2);
    delete_clips(&s, &[second]).unwrap();
    web_clip(&s, "third");
    assert_eq!(rows().len(), 2);
}

#[test]
fn regression_history_move() {
    let (dir, s) = protected();
    let id = web_clip(&s, "first");
    let v = s.vault.lock().unwrap();
    let old = s.library.rows(&v).unwrap()[0].clone();
    let bytes = std::fs::read(&old.item.path).unwrap();
    v.edit_clip(
        &id,
        &old.relative_path,
        &old.item.revision,
        "second",
        &Default::default(),
    )
    .unwrap();
    let moved = v.move_clip(&id, "Next").unwrap();
    s.library.vault_changed();
    assert_eq!(s.library.rows(&v).unwrap().len(), 1);
    std::fs::write(dir.path().join("notes").join(moved.relative_path), bytes).unwrap();
    s.library.vault_changed();
    assert!(s.library.rows(&v).is_err());
}

#[test]
fn regression_view_reorder_rolls_back() {
    let (_dir, s) = keeping(false);
    let save = |name: &str| records(&s, "view_save", &json!({"view":{"kind":"clips","name":name}})).unwrap();
    let a = save("a");
    let b = save("b");
    db(&s)
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER reject_second BEFORE UPDATE ON library_documents
        WHEN json_extract(NEW.value,'$.order')=1 BEGIN SELECT RAISE(ABORT,'blocked'); END;",
        )
        .unwrap();
    // Swapping the first two views writes order 1, which the trigger refuses.
    let mut ids: Vec<Value> = records(&s, "views_list", &json!({"kind":"clips"})).unwrap().as_array().unwrap()
        .iter().map(|v| v["id"].clone()).collect();
    ids.swap(0, 1);
    assert!(records(&s, "views_order", &json!({"kind":"clips","ids":ids})).is_err());
    assert_eq!(metadata(&s, "view", ALL_CLIPS).unwrap()["order"], 0);
    assert_eq!(metadata(&s, "view", key(&b, "id").unwrap()).unwrap()["order"], 6);
    assert!(a["order"] == 5);
}

#[test]
fn regression_folder_failure_restores_completed_moves() {
    let (dir, s) = keeping(false);
    let id = web_clip(&s, "text");
    let extra = dir.path().join("notes/clips/Work/unrelated.txt");
    std::fs::write(&extra, "keep").unwrap();
    assert!(folders(&s, "folder_delete", &json!({"vaultId":"one","path":"Work"})).is_err());
    assert_eq!(clip(&s, "clip_get", &json!({"id":id})).unwrap()["folder"], "Work");
    assert_eq!(std::fs::read(extra).unwrap(), b"keep");
}

#[test]
fn regression_category_retry_after_feed_failure() {
    let (_dir, s) = keeping(false);
    let cid = categories(&s, "category_add", &json!({"name":"Old"})).unwrap()["id"].clone();
    let feed = s
        .subscriptions
        .lock()
        .unwrap()
        .add(&clipperfeed_core::AddSubscriptionInput {
            feed_url: "https://example.org/feed".into(),
            topic: Some("Old".into()),
            ..Default::default()
        })
        .unwrap();
    let conn = db(&s).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER reject_topic BEFORE UPDATE OF topic ON subscriptions
        BEGIN SELECT RAISE(ABORT,'blocked'); END;",
    )
    .unwrap();
    let rename = || categories(&s, "category_rename", &json!({"id":cid,"name":"New"}));
    assert!(rename().is_err());
    conn.execute_batch("DROP TRIGGER reject_topic").unwrap();
    rename().unwrap();
    assert_eq!(
        s.subscriptions
            .lock()
            .unwrap()
            .get(&feed.id)
            .unwrap()
            .unwrap()
            .topic
            .as_deref(),
        Some("New")
    );
}

#[test]
fn regression_snapshot_never_follows_switch() {
    let (dir, s) = keeping(false);
    let base = tempfile::tempdir().unwrap();
    let catalog = Catalog::open(base.path()).unwrap();
    let a = catalog.register(&dir.path().join("notes"), None).unwrap();
    *catalog.active.lock().unwrap() = Some(a.vault_id.clone());
    let live = AppStateHandle(Arc::new(Mutex::new(Some(s.clone()))));
    let request = json!({"vaultId":a.vault_id});
    let epoch = catalog.epoch();
    let frozen = bound(&live, &catalog, &request, epoch).unwrap();
    let (other, b) = keeping(false);
    let next = catalog.register(&other.path().join("notes"), None).unwrap();
    s.feed.stop.cancel();
    *live.0.lock().unwrap() = Some(b);
    catalog.bump().unwrap();
    *catalog.active.lock().unwrap() = Some(next.vault_id);
    assert!(bound(&live, &catalog, &request, catalog.epoch()).is_err());
    *catalog.active.lock().unwrap() = Some(a.vault_id);
    assert!(bound(&live, &catalog, &request, epoch).is_err());
    assert!(Arc::ptr_eq(&frozen.clone_state().unwrap().vault, &s.vault));
    assert!(!Arc::ptr_eq(&live.clone_state().unwrap().vault, &s.vault));
}
#[test]
fn failed_refresh_allows_path_reuse() {
    let (_dir, s) = protected();
    let id = web_clip(&s, "first");
    let rows = || s.library.rows(&s.vault.lock().unwrap()).unwrap();
    assert_eq!(rows().len(), 1);
    let conn = db(&s).unwrap();
    let block = "CREATE TRIGGER blocked BEFORE DELETE ON clip_index BEGIN SELECT RAISE(ABORT,'busy'); END;";
    conn.execute_batch(block).unwrap();
    assert_eq!(move_clips(&s, &[id], "Next", |_| true).unwrap().ids.len(), 1);
    conn.execute_batch("DROP TRIGGER blocked").unwrap();
    let second = web_clip(&s, "second");
    assert_eq!(rows().len(), 2);
    conn.execute_batch(block).unwrap();
    delete_clips(&s, &[second]).unwrap();
    conn.execute_batch("DROP TRIGGER blocked").unwrap();
    web_clip(&s, "third");
    assert_eq!(rows().len(), 2);
}

#[test]
fn round2_category_save() {
    let (_dir, s) = keeping(false);
    let id = web_clip(&s, "original");
    let cat = categories(&s, "category_add", &json!({"name":"Projects"})).unwrap();
    let get = || clip(&s, "clip_get", &json!({"id":id})).unwrap();
    let save = |category: Value| clip(&s, "clip_save", &json!({
        "id":id, "expectedRevision":get()["revision"], "properties":{"categoryId":category}
    }));
    save(cat["id"].clone()).unwrap();
    let before = get();
    assert_eq!(before["properties"]["categoryId"], cat["id"]);
    assert!(save(json!(uuid::Uuid::new_v4().to_string())).is_err());
    assert_eq!(get()["revision"], before["revision"]);
    save(Value::Null).unwrap();
    assert_eq!(get()["properties"]["categoryId"], Value::Null);
}

#[test]
fn round2_relative_images() {
    for (_dir,s) in [keeping(false), protected()] {
        let name = format!("{}.png", uuid::Uuid::new_v4());
        let id = web_clip(&s, &format!("![](./{name}) ![](diagram%201.png) ![](img/chart.png) ![](diagram.png)"));
        let vault = s.vault.lock().unwrap();
        for (folder, file) in [("Work", name.as_str()), ("Work", "diagram 1.png"),
            ("Work/img", "chart.png"), ("Work", "diagram.png")] {
            vault.save_attachment(folder, file, fixture::PNG).unwrap();
        }
        drop(vault);
        for folder in ["Work", "Next", "Work"] {
            if clip(&s, "clip_get", &json!({"id":id})).unwrap()["folder"] != folder {
                assert_eq!(move_clips(&s, &[id.clone()], folder, |_| true).unwrap().ids.len(), 1);
            }
            let doc = clip(&s, "clip_get", &json!({"id":id})).unwrap();
            assert_eq!(doc["attachments"].as_array().unwrap().len(), 4, "{folder}: {}", doc["attachments"]);
        }
    }
}

#[test]
fn round2_missing_image() {
    let (_dir,s) = keeping(false);
    let body = format!("![]({}.png)", uuid::Uuid::new_v4());
    let id = web_clip(&s, &body);
    assert_eq!(move_clips(&s, &[id.clone()], "Next", |_| true).unwrap().ids.len(), 1);
    assert_eq!(clip(&s, "clip_get", &json!({"id":id})).unwrap()["markdown"].as_str().unwrap().trim(), body);
}

#[test]
fn round2_atom_filing() {
    let (_dir,s) = keeping(false);
    let sub = s.subscriptions.lock().unwrap().add(&clipperfeed_core::AddSubscriptionInput {
        feed_url: "https://example.org/rss".into(), ..Default::default()
    }).unwrap();
    let xml = br#"<feed xmlns="http://www.w3.org/2005/Atom"><title>Test</title><id>urn:feed</id>
      <updated>2024-06-01T00:00:00Z</updated><entry><id>urn:one</id><title>Post</title>
      <link href="https://example.org/one"/><updated>2024-06-01T00:00:00Z</updated>
      <author><name>Ada Reed</name><email>ada@example.org</email></author></entry></feed>"#;
    let report = clipperfeed_core::feed::parse_feed(xml).unwrap();
    let feeds = s.feeds.lock().unwrap();
    feeds.upsert_entries(&sub.id, &report.entries).unwrap();
    let row = feeds.list_entries(&sub.id, false).unwrap().remove(0);
    assert_eq!(row.published_at, Some(1717200000));
    drop(feeds);
    let copy = file_article(&s, &row.id, "Work").unwrap();
    let doc = clip(&s, "clip_get", &json!({"id":copy.clip_id})).unwrap();
    assert_eq!(json!([doc["properties"]["author"],doc["properties"]["published"]]), json!(["Ada Reed",null]));

    let mut entries = report.entries;
    entries[0].content = Some(r#"<meta property="article:published_time" content="2021-04-02">"#.into());
    for (published, expected) in [(None, "2021-04-02"), (Some(1609459200), "2021-01-01")] {
        entries[0].published_at = published.and_then(|t| chrono::DateTime::from_timestamp(t, 0));
        s.feeds.lock().unwrap().upsert_entries(&sub.id, &entries).unwrap();
        let copy = file_article(&s, &row.id, "Work").unwrap();
        let doc = clip(&s, "clip_get", &json!({"id":copy.clip_id})).unwrap();
        assert_eq!(doc["properties"]["published"], expected);
    }
}

#[test]
fn round2_undo_retry() {
    let (_dir,s) = keeping(false);
    let sub = s.subscriptions.lock().unwrap().add(&clipperfeed_core::AddSubscriptionInput {
        feed_url: "https://example.org/rss".into(), ..Default::default()
    }).unwrap();
    let conn = db(&s).unwrap();
    conn.execute("INSERT INTO feed_entries(id,subscription_id,entry_id,read,fetched_at) VALUES('post',?,'p',0,1)", [&sub.id]).unwrap();
    let removed = data(&s,"feed_unfollow",&json!({"vaultId":"one","id":sub.id})).unwrap();
    let r = json!({"vaultId":"one","token":removed["undo"]["token"]});
    conn.execute_batch("CREATE TRIGGER blocked BEFORE INSERT ON feed_entries BEGIN SELECT RAISE(ABORT,'busy'); END;").unwrap();
    assert!(data(&s,"feed_unfollow_undo",&r).is_err());
    conn.execute_batch("DROP TRIGGER blocked").unwrap();
    assert_eq!(data(&s,"feed_unfollow_undo",&r).unwrap()["total"], 1);
    assert!(data(&s,"feed_unfollow_undo",&r).is_err());
}

#[test]
fn round2_learning_undo() {
    let (_dir,s) = keeping(false);
    let cat = categories(&s, "category_add", &json!({"name":"Projects"})).unwrap();
    let conn = db(&s).unwrap();
    conn.execute("INSERT INTO classifier_activity(id,category_id,observed_at,kind) VALUES('activity',?,1,'read')", [cat["id"].as_str().unwrap()]).unwrap();
    let cleared = data(&s,"learning_clear",&json!({"vaultId":"one"})).unwrap();
    let r = json!({"vaultId":"one","token":cleared["undo"]["token"]});
    conn.execute_batch("CREATE TRIGGER blocked BEFORE INSERT ON classifier_activity BEGIN SELECT RAISE(ABORT,'busy'); END;").unwrap();
    assert!(data(&s,"learning_undo",&r).is_err());
    conn.execute_batch("DROP TRIGGER blocked").unwrap();
    data(&s,"learning_undo",&r).unwrap();
    assert_eq!(conn.query_row("SELECT count(*) FROM classifier_activity", [], |row| row.get::<_,i64>(0)).unwrap(), 1);
    assert!(data(&s,"learning_undo",&r).is_err());
}

#[test]
fn pending_move_survives_reopen_and_rejects_external_replacement() {
    let (_dir, s) = protected();
    let first = web_clip(&s, "first");
    let other = create(&s, "Other".into(), Some("Work".into()), "other".into(), String::new(), Default::default()).unwrap();
    let db_path = s.feed.db_path.clone();
    let rows = s.library.rows(&s.vault.lock().unwrap()).unwrap();
    let original = &rows.iter().find(|r| r.id == first).unwrap().item.path;
    let second = &rows.iter().find(|r| r.id == other["id"].as_str().unwrap()).unwrap().item.path;
    // Interrupt after the rename and before the hub refresh.
    s.vault.lock().unwrap().move_clip(&first, "Next").unwrap();
    drop(s);
    let s = crate::build_state(db_path.clone(), Some(db_path.with_file_name("config.json"))).unwrap();
    std::fs::copy(second, original).unwrap();
    assert_eq!(json!(s.library.rows(&s.vault.lock().unwrap()).err().unwrap())["code"], "conflict");
    std::fs::remove_file(original).unwrap();
    web_clip(&s, "reuse");
    assert_eq!(s.library.rows(&s.vault.lock().unwrap()).unwrap().len(), 3);

}

#[test]
fn the_window_layout_is_kept_in_the_vault_database() {
    let (dir, s) = keeping(false);
    assert_eq!(records(&s, "layout_get", &json!({})).unwrap(), json!({"layout":null}));
    let layout = json!({"panes":[{"tabs":[{"id":"t1","title":"ملفّاتك لك","hist":[{"view":"clips.clip","params":{"id":"abc"}}],"pos":0}]}]});
    assert_eq!(records(&s, "layout_set", &json!({"layout":layout})).unwrap(), Value::Null);
    assert_eq!(records(&s, "layout_get", &json!({})).unwrap()["layout"], layout);
    // One record, replaced by the next save, and read again from the same database after a restart.
    let next = json!({"panes":[]});
    records(&s, "layout_set", &json!({"layout":next})).unwrap();
    let rows: i64 = db(&s).unwrap().query_row("SELECT count(*) FROM library_documents WHERE kind='layout'", [], |row| row.get(0)).unwrap();
    assert_eq!(rows, 1);
    let again = crate::build_state(dir.path().join("vault.db"), Some(dir.path().join("config.json"))).unwrap();
    assert_eq!(records(&again, "layout_get", &json!({})).unwrap()["layout"], next);
    // Only an object of a sane size is kept; null forgets it. Views and settings are not disturbed.
    for bad in [json!("text"), json!([1]), json!({"big":"x".repeat(600 * 1024)})] {
        assert!(records(&s, "layout_set", &json!({"layout":bad})).is_err());
    }
    assert_eq!(records(&s, "layout_get", &json!({})).unwrap()["layout"], next);
    records(&s, "layout_set", &json!({"layout":null})).unwrap();
    assert_eq!(records(&s, "layout_get", &json!({})).unwrap(), json!({"layout":null}));
    assert_eq!(view_names(&s).len(), 5);
    assert_eq!(records(&s, "vault_settings_get", &json!({})).unwrap()["keepPictures"], false);
}

fn view_names(s: &AppState) -> Vec<String> {
    records(s, "views_list", &json!({"kind":"clips"})).unwrap().as_array().unwrap()
        .iter().map(|v| v["name"].as_str().unwrap().to_string()).collect()
}

#[test]
fn a_vault_gets_its_starter_views_once() {
    let (_dir, s) = keeping(false);
    assert_eq!(view_names(&s), ["All clips", "By folder", "Table", "Saved by day", "To file"]);
    let all = records(&s, "views_list", &json!({"kind":"clips"})).unwrap();
    assert_eq!(all[0]["id"], ALL_CLIPS);
    assert_eq!(all[1]["layout"], "board");
    assert_eq!(all[1]["group"], "folder");
    assert_eq!(all[2]["sort"], "title");
    assert_eq!(all[3]["layout"], "timeline");
    assert_eq!(all[4]["flag"], "to_file");
    for (n, v) in all.as_array().unwrap().iter().enumerate() {
        assert_eq!(v["order"], n);
        for field in ["status", "sort", "group", "hide", "pictures"] {
            assert!(!v[field].is_null(), "{field} is filled");
        }
    }
    assert!(records(&s, "views_list", &json!({"kind":"articles"})).unwrap().as_array().unwrap().is_empty());
    // A deleted view stays deleted, also for the next reader of the same database.
    records(&s, "view_delete", &json!({"id":"table"})).unwrap();
    records(&s, "view_delete", &json!({"id":"to-file"})).unwrap();
    assert_eq!(view_names(&s), ["All clips", "By folder", "Saved by day"]);
    assert_eq!(view_names(&s), ["All clips", "By folder", "Saved by day"]);
    // "All clips" cannot be deleted, and the quick switcher lists the same views.
    let refused = records(&s, "view_delete", &json!({"id":ALL_CLIPS})).unwrap_err();
    assert_eq!(serde_json::to_value(&refused).unwrap()["code"], "conflict");
    let found = search::query(&s, "switcher_find", &json!({"text":"saved by"})).unwrap();
    assert_eq!(found[0]["id"], "saved-by-day");
    // A name is used once.
    let twice = records(&s, "view_save", &json!({"view":{"kind":"clips","name":" by FOLDER "}})).unwrap_err();
    assert_eq!(serde_json::to_value(&twice).unwrap()["code"], "already_exists");
    let renamed = records(&s, "view_save", &json!({"view":{"id":"by-folder","kind":"clips","name":"By folder","layout":"table"}})).unwrap();
    assert_eq!(renamed["layout"], "table");
}

#[test]
fn a_vault_from_before_starter_views_keeps_its_own_and_gains_the_rest() {
    let (_dir, s) = keeping(false);
    put(&s, "view", json!({"id":"mine","kind":"clips","name":"Reading list","layout":"table","order":0})).unwrap();
    put(&s, "view", json!({"id":"own-table","kind":"clips","name":"table","layout":"table","order":1})).unwrap();
    put(&s, "view", json!({"id":"news","kind":"articles","name":"All articles","layout":"card","order":0})).unwrap();
    assert_eq!(view_names(&s), ["All clips", "By folder", "Saved by day", "To file", "Reading list", "table"]);
    let articles = records(&s, "views_list", &json!({"kind":"articles"})).unwrap();
    assert_eq!(articles.as_array().unwrap().len(), 1);
    // "All clips" taken out behind the hub's back (an older build allowed it) comes back first; the others do not.
    remove(&s, "view", ALL_CLIPS).unwrap();
    remove(&s, "view", "by-folder").unwrap();
    assert_eq!(view_names(&s), ["All clips", "Saved by day", "To file", "Reading list", "table"]);
    let all = records(&s, "views_list", &json!({"kind":"clips"})).unwrap();
    assert_eq!(all.as_array().unwrap().iter().map(|v| v["order"].as_u64().unwrap()).collect::<Vec<_>>(), [0, 1, 2, 3, 4]);
}

#[cfg(windows)]
#[test]
fn last_case_alias() {
    let (dir,s) = protected();
    let root = dir.path().join("notes");
    std::fs::rename(root.join("clips"), root.join("Clips")).unwrap();
    let save = || create(&s, "Alias".into(), None, "body".into(), String::new(), Default::default()).unwrap();
    let first = save();
    let rows = || s.library.rows(&s.vault.lock().unwrap()).unwrap();
    assert_eq!(rows().len(), 1);
    let conn = db(&s).unwrap();
    conn.execute_batch("CREATE TRIGGER blocked BEFORE DELETE ON clip_index BEGIN SELECT RAISE(ABORT,'busy'); END;").unwrap();
    assert_eq!(move_clips(&s, &[key(&first,"id").unwrap().into()], "Next", |_| true).unwrap().ids.len(), 1);
    conn.execute_batch("DROP TRIGGER blocked").unwrap();
    save();
    assert_eq!(rows().len(), 2);
}

fn outside_picture(folder: bool) {
    let (dir,s) = keeping(false);
    let made = create(&s, "Drawing".into(), Some("Work/2026".into()), "![map](../../../assets/diagram.png)".into(), String::new(), Default::default()).unwrap();
    let assets = dir.path().join("notes/assets");
    std::fs::create_dir(&assets).unwrap();
    std::fs::write(assets.join("diagram.png"),fixture::PNG).unwrap();
    let get = || clip(&s,"clip_get",&made).unwrap()["attachments"][0]["sizeBytes"].clone();
    assert_eq!(get(),fixture::PNG.len());
    {
        let v = s.vault.lock().unwrap();
        if folder { v.relocate_folder("Work/2026","2026").unwrap(); }
        else { v.move_clip(key(&made,"id").unwrap(),"Inbox").unwrap(); }
        s.library.paths_changed(&v);
    }
    assert_eq!(get(),fixture::PNG.len());
}
#[test]
fn last_folder_picture() { outside_picture(true); }
#[test]
fn last_clip_picture() { outside_picture(false); }

#[test]
fn last_collision_picture() {
    for (_dir,s) in [keeping(false),protected()] {
        let id = web_clip(&s, "![one](diagram.png) ![two](<diagram.png> \"caption\")");
        let v = s.vault.lock().unwrap();
        v.save_attachment("Work","diagram.png",fixture::PNG).unwrap();
        v.save_attachment("Next","diagram.png",b"other").unwrap();
        v.move_clip(&id,"Next").unwrap();
        s.library.paths_changed(&v);
        drop(v);
        let got = clip(&s,"clip_get",&json!({"id":id})).unwrap();
        assert_eq!(got["attachments"].as_array().unwrap().len(),2);
        assert!(got["markdown"].as_str().unwrap().contains("\"caption\""));
    }
}

#[test]
fn last_digits() {
    let (_dir,s) = keeping(false);
    for title in ["9 Notes","Field Notes","١ Notes"] {
        create(&s,title.into(),None,"text".into(),String::new(),Default::default()).unwrap();
    }
    let mut cursor = Value::Null;
    for title in ["١ Notes","9 Notes","Field Notes"] {
        let page = listing(&s,"clips_page",&json!({"query":{"sort":"title"},"limit":1,"cursor":cursor})).unwrap();
        assert_eq!(page["items"][0]["title"],title);
        cursor = page["nextCursor"].clone();
    }
    assert!(cursor.is_null());
    assert!(text::natural_cmp("١ Notes","Field Notes").is_lt());
}

#[test]
fn last_category_rename() {
    let (_dir,s) = keeping(false);
    let id = web_clip(&s,"original");
    let cid = categories(&s,"category_add",&json!({"name":"Research"})).unwrap()["id"].clone();
    let doc = clip(&s,"clip_get",&json!({"id":id})).unwrap();
    let request = json!({"id":id,"expectedRevision":doc["revision"],"properties":{"categoryId":cid}});
    let held = s.library.settings.lock().unwrap();
    let (tx,rx) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| tx.send(clip(&s,"clip_save",&request)).unwrap());
        let early = rx.recv_timeout(std::time::Duration::from_millis(500));
        s.classifier.lock().unwrap().rename_category(uuid(cid.as_str().unwrap()).unwrap(),"Reference").unwrap();
        drop(held);
        early.unwrap_or_else(|_|rx.recv().unwrap()).unwrap();
    });
    assert_eq!(clip(&s,"clip_get",&json!({"id":id})).unwrap()["properties"]["categoryId"],cid);
}

#[test]
fn last_view_collision() {
    let (_dir,s) = keeping(false);
    for (id,name) in [("mine","All clips"),("other","All clips (2)")] {
        put(&s,"view",json!({"id":id,"kind":"clips","name":name,"layout":"board"})).unwrap();
    }
    let all = views(&s).unwrap();
    assert_eq!(all[0]["id"],ALL_CLIPS);
    assert_eq!(all[0]["name"],"All clips");
    let mine = all.iter().find(|v| v["id"]=="mine").unwrap();
    assert_eq!(mine["layout"],"board");
    for view in [&all[0],mine] {
        records(&s,"view_save",&json!({"view":view})).unwrap();
    }
    assert_eq!(views(&s).unwrap(),all);
    // An upgrade that already persisted duplicate tabs must also be repaired.
    put(&s,"view",json!({"id":"mine","kind":"clips","name":"ALL CLIPS","layout":"board","order":5})).unwrap();
    let fixed = views(&s).unwrap();
    assert_eq!(fixed.iter().find(|v| v["id"]=="mine").unwrap()["name"],"All clips (3)");
}

#[test]
fn last_refresh_waits_for_startup_writer() {
    let (_dir,s) = protected();
    let writer = db(&s).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(350));
            writer.execute_batch("COMMIT").unwrap();
        });
        assert!(s.library.rows(&s.vault.lock().unwrap()).unwrap().is_empty());
    });
}

#[test]
fn an_unsaved_edit_stays_until_it_is_acknowledged_by_name() {
    let (_dir, s) = keeping(false);
    let note = clip(&s, "clip_create", &json!({"title":"Draft note","markdown":"In the file.","folder":"Work"})).unwrap();
    let id = note["id"].as_str().unwrap();
    let draft = |s: &AppState| clip(s, "clip_get", &json!({"id":id})).unwrap()["draft"].clone();
    assert!(draft(&s).is_null());
    // The whole edit is kept: the text with its properties, the body, and the revision it started from.
    let text = "---\ntitle: A new title\ntags: [one, two]\n---\nTyped before the end.";
    clip(&s, "draft_keep", &json!({"id":id,"draft":"d1","text":text,"markdown":"Typed before the end.","baseRevision":note["revision"]})).unwrap();
    let kept = draft(&s);
    assert_eq!((kept["id"].as_str(), kept["text"].as_str(), kept["markdown"].as_str()), (Some("d1"), Some(text), Some("Typed before the end.")));
    assert_eq!(kept["baseRevision"], note["revision"]);
    assert!(kept["savedAt"].as_i64().unwrap() > 0);
    // Reading does not use it up, also not after the database is opened again.
    assert_eq!(draft(&s), kept);
    let again = crate::build_state(s.feed.db_path.clone(), Some(s.feed.db_path.with_file_name("config.json"))).unwrap();
    assert_eq!(draft(&again)["text"], text);
    drop(again);
    // Dropping another draft, or saving with another draft's name, leaves this one.
    clip(&s, "draft_drop", &json!({"id":id,"draft":"other"})).unwrap();
    assert_eq!(draft(&s)["id"], "d1");
    let saved = clip(&s, "clip_save", &json!({"id":id,"expectedRevision":note["revision"],"markdown":"Saved from another tab.","draft":"other"})).unwrap();
    assert_eq!(draft(&s)["id"], "d1");
    // A newer draft takes its place; the old name no longer removes anything.
    clip(&s, "draft_keep", &json!({"id":id,"draft":"d2","text":null,"markdown":"Newer.","baseRevision":saved["revision"]})).unwrap();
    clip(&s, "draft_drop", &json!({"id":id,"draft":"d1"})).unwrap();
    assert_eq!((draft(&s)["id"].as_str(), draft(&s)["text"].is_null()), (Some("d2"), true));
    // Saving that draft acknowledges it in the same step.
    clip(&s, "clip_save", &json!({"id":id,"expectedRevision":saved["revision"],"markdown":"Newer.","draft":"d2"})).unwrap();
    assert!(draft(&s).is_null());
    // Without a name the clip's draft goes, whatever it is called. A draft kept without a name gets one.
    clip(&s, "draft_keep", &json!({"id":id,"markdown":"Old window."})).unwrap();
    assert!(!draft(&s)["id"].as_str().unwrap().is_empty());
    clip(&s, "draft_drop", &json!({"id":id})).unwrap();
    assert!(draft(&s).is_null());
    // A clip that is not there keeps nothing; forgetting its draft is no error.
    let missing = clip(&s, "draft_keep", &json!({"id":"nowhere","draft":"d3","markdown":"x"})).unwrap_err();
    assert_eq!(serde_json::to_value(&missing).unwrap()["code"], "not_found");
    clip(&s, "draft_drop", &json!({"id":"nowhere","draft":"d3"})).unwrap();
    for bad in [json!({"id":id,"draft":"d4"}), json!({"id":id,"draft":"","markdown":"x"}), json!({"id":id,"markdown":"x","text":7}), json!({"id":id,"markdown":"x","baseRevision":"r"})] {
        assert!(clip(&s, "draft_keep", &bad).is_err(), "{bad}");
    }
    assert!(draft(&s).is_null());
}

#[test]
fn a_picture_added_in_an_unsaved_edit_is_among_the_attachments() {
    let (_dir, s) = keeping(false);
    let note = clip(&s, "clip_create", &json!({"title":"Draft picture","markdown":"In the file.","folder":"Work"})).unwrap();
    let id = note["id"].as_str().unwrap();
    let added = data(&s, "clip_picture_add", &json!({"id":id,"name":"new.png","data":"iVBORw0KGgo="})).unwrap();
    let target = added["target"].as_str().unwrap();
    // Not in the file, so not among the attachments yet.
    let before = clip(&s, "clip_get", &json!({"id":id})).unwrap();
    assert!(before["attachments"].as_array().unwrap().is_empty());
    // The edit that uses it is kept as a draft: the picture can be shown when the edit is continued.
    let unsaved = format!("In the file.\n\n![new]({target})");
    clip(&s, "draft_keep", &json!({"id":id,"draft":"d1","text":null,"markdown":unsaved})).unwrap();
    let got = clip(&s, "clip_get", &json!({"id":id})).unwrap();
    let found: Vec<_> = got["attachments"].as_array().unwrap().iter().map(|a| a["target"].as_str().unwrap()).collect();
    assert_eq!(found, [target]);
    assert!(got["attachments"][0]["url"].as_str().is_some_and(|url| !url.is_empty()));
    // A picture that both the file and the draft use is listed once.
    let saved = clip(&s, "clip_save", &json!({"id":id,"expectedRevision":note["revision"],"markdown":unsaved})).unwrap();
    assert!(!saved["revision"].is_null());
    assert_eq!(clip(&s, "clip_get", &json!({"id":id})).unwrap()["attachments"].as_array().unwrap().len(), 1);
}
