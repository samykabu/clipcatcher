//! The update path against a server on this PC, with a key made for each test.
//! Nothing here asks GitHub, and nothing is installed: the tests stop before the setup file runs.
#![cfg(debug_assertions)]
use super::*;
use base64::Engine;
use std::{
    collections::HashMap,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
};
use tauri::test::{mock_builder, mock_context, noop_assets, MockRuntime};

/// A key pair as `tauri signer generate` makes it, never written anywhere.
struct Key {
    pair: minisign::KeyPair,
    public: String,
}
impl Key {
    fn new() -> Self {
        let pair = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
        let public = base64::engine::general_purpose::STANDARD.encode(pair.pk.to_box().unwrap().to_string());
        Self { pair, public }
    }
    /// The signature `tauri signer sign --app-version` makes: the version is in the trusted comment.
    fn sign(&self, file: &[u8], version: Option<&str>) -> String {
        let comment = match version {
            Some(version) => format!("timestamp:1798329600\tfile:setup.exe\tversion:{version}"),
            None => "timestamp:1798329600\tfile:setup.exe".to_string(),
        };
        let signed = minisign::sign(Some(&self.pair.pk), &self.pair.sk, std::io::Cursor::new(file), Some(&comment), Some("signature from a test key")).unwrap();
        base64::engine::general_purpose::STANDARD.encode(signed.to_string())
    }
}

#[derive(Clone)]
enum Reply {
    /// Status, extra header lines, body. With `length`: a Content-Length header.
    Bytes { status: u16, headers: Vec<String>, body: Vec<u8>, length: bool },
    /// The connection drops before any response.
    Disconnect,
    /// Takes the request and never answers.
    Silent,
    /// Says `declared` bytes (or no length), sends `first`, waits, then sends `rest`.
    Slow { declared: Option<usize>, first: Vec<u8>, wait: Duration, rest: Vec<u8> },
}
fn ok(body: impl Into<Vec<u8>>) -> Reply {
    Reply::Bytes { status: 200, headers: vec![], body: body.into(), length: true }
}
fn redirect(to: &str) -> Reply {
    Reply::Bytes { status: 302, headers: vec![format!("Location: {to}")], body: vec![], length: true }
}

/// A web server for one test. It keeps the head of every request it got.
struct Server {
    port: u16,
    routes: Arc<Mutex<HashMap<String, Reply>>>,
    seen: Arc<Mutex<Vec<String>>>,
}
impl Server {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let routes: Arc<Mutex<HashMap<String, Reply>>> = Default::default();
        let seen: Arc<Mutex<Vec<String>>> = Default::default();
        let (known, heard) = (routes.clone(), seen.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (known, heard) = (known.clone(), heard.clone());
                std::thread::spawn(move || answer(stream, &known, &heard));
            }
        });
        Self { port, routes, seen }
    }
    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }
    fn route(&self, path: &str, reply: Reply) {
        self.routes.lock().unwrap().insert(path.into(), reply);
    }
    fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}
fn answer(mut stream: TcpStream, routes: &Mutex<HashMap<String, Reply>>, seen: &Mutex<Vec<String>>) {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        match stream.read(&mut byte) {
            Ok(1) => head.push(byte[0]),
            _ => return,
        }
    }
    let head = String::from_utf8_lossy(&head).to_string();
    let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
    seen.lock().unwrap().push(head);
    let reply = routes.lock().unwrap().get(&path).cloned();
    let _ = match reply {
        None => stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
        Some(Reply::Disconnect) => return,
        Some(Reply::Silent) => {
            std::thread::sleep(Duration::from_secs(6));
            Ok(())
        }
        Some(Reply::Bytes { status, headers, body, length }) => {
            let mut text = format!("HTTP/1.1 {status} X\r\nConnection: close\r\n");
            if length {
                text += &format!("Content-Length: {}\r\n", body.len());
            }
            for header in headers {
                text += &format!("{header}\r\n");
            }
            stream.write_all(text.as_bytes()).and_then(|_| stream.write_all(b"\r\n")).and_then(|_| stream.write_all(&body))
        }
        Some(Reply::Slow { declared, first, wait, rest }) => {
            let mut text = "HTTP/1.1 200 X\r\nConnection: close\r\n".to_string();
            if let Some(declared) = declared {
                text += &format!("Content-Length: {declared}\r\n");
            }
            let sent = stream.write_all(text.as_bytes()).and_then(|_| stream.write_all(b"\r\n")).and_then(|_| stream.write_all(&first)).and_then(|_| stream.flush());
            std::thread::sleep(wait);
            sent.and_then(|_| stream.write_all(&rest))
        }
    };
}

/// An app that updates from the test server. `separate`: a separate copy.
struct World {
    app: tauri::App<MockRuntime>,
    server: Server,
    key: Key,
    _data: tempfile::TempDir,
}
impl World {
    fn new() -> Self {
        let key = Key::new();
        let trusted = key.public.clone();
        Self::with(key, &trusted, false)
    }
    /// `trusted`: the public key the app is built with.
    fn with(key: Key, trusted: &str, separate: bool) -> Self {
        let server = Server::start();
        let source = Source::local(&server.url("/latest.json"), trusted).unwrap();
        let data = tempfile::tempdir().unwrap();
        let app = app(Some(source), separate, data.path());
        Self { app, server, key, _data: data }
    }
    fn handle(&self) -> &tauri::AppHandle<MockRuntime> {
        self.app.handle()
    }
    fn running(&self) -> semver::Version {
        self.app.package_info().version.clone()
    }
    fn newer(&self) -> String {
        let mut version = self.running();
        version.minor += 1;
        version.to_string()
    }
    /// Publishes `file` as `version`, signed for `signed_as` with this world's key.
    fn publish(&self, version: &str, file: &[u8], signed_as: Option<&str>) {
        self.announce(version, &self.key.sign(file, signed_as), &self.server.url("/setup.exe"));
        self.server.route("/setup.exe", ok(file));
    }
    fn announce(&self, version: &str, signature: &str, url: &str) {
        let manifest = json!({"version": version, "notes": "- Faster search.\n- Fewer clicks.", "pub_date": "2026-12-27T00:00:00Z",
            "platforms": {"windows-x86_64": {"signature": signature, "url": url}}});
        self.server.route("/latest.json", ok(manifest.to_string()));
    }
    fn check(&self, by_hand: bool) -> Value {
        tauri::async_runtime::block_on(check(self.handle(), by_hand))
    }
    fn view(&self) -> Value {
        self.app.state::<Updates>().view()
    }
    /// Waits until the state is as asked. A test that waits ten seconds has failed.
    fn until(&self, what: &str, done: impl Fn(&Value) -> bool) -> Value {
        let start = Instant::now();
        loop {
            let view = self.view();
            if done(&view) {
                return view;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "{what}: {view}");
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    /// "Update now", and the end of the download whatever it is.
    fn download(&self) -> Value {
        assert_eq!(download(self.handle()).unwrap()["phase"], "downloading");
        self.until("download ends", |view| view["phase"] != "downloading")
    }
    fn package(&self) -> Option<Vec<u8>> {
        self.app.state::<Updates>().lock().package.as_ref().map(|package| package.to_vec())
    }
}
fn app(source: Option<Source>, separate: bool, data: &std::path::Path) -> tauri::App<MockRuntime> {
    let mut context = mock_context(noop_assets());
    // As tauri.conf.json: the plugin does not start without its part of the configuration.
    context.config_mut().plugins.0.insert("updater".into(), json!({"endpoints": [ENDPOINT], "pubkey": NO_KEY, "requireSignedVersion": true}));
    mock_builder()
        .plugin(plugin(source.as_ref()))
        .manage(Updates::new(source, separate))
        .manage(Catalog::open(data).unwrap())
        .build(context)
        .unwrap()
}
const SETUP: &[u8] = b"MZ made-up setup file, version two";
fn problem(view: &Value) -> (&str, &str) {
    (view["problem"]["code"].as_str().unwrap_or(""), view["problem"]["message"].as_str().unwrap_or(""))
}

#[test]
fn a_newer_version_is_offered_then_downloaded_and_checked_only_when_asked() {
    let w = World::new();
    let newer = w.newer();
    w.publish(&newer, SETUP, Some(&newer));
    // The app's own check: it finds the version and downloads nothing.
    let view = w.check(false);
    assert_eq!(view["phase"], "available");
    assert_eq!(view["version"], newer.as_str());
    assert_eq!(view["current"], crate::whats_new::CURRENT);
    assert_eq!(view["notes"], "- Faster search.\n- Fewer clicks.");
    assert_eq!(view["problem"], Value::Null);
    assert!(view["checkedAt"].as_i64().unwrap() > 1_700_000_000);
    assert_eq!(view["mode"], "on");
    assert_eq!(w.server.seen().len(), 1);
    assert!(w.package().is_none());
    // What the window is told never holds the address or the signature.
    assert!(!view.to_string().contains("127.0.0.1") && !view.to_string().contains("setup.exe"));
    assert_eq!(view.as_object().unwrap().len(), 10);
    // "Update now".
    let view = w.download();
    assert_eq!(view["phase"], "ready");
    assert_eq!(view["received"], SETUP.len());
    assert_eq!(view["total"], SETUP.len());
    assert_eq!(w.package().as_deref(), Some(SETUP));
    // A check does not throw the downloaded file away.
    assert_eq!(w.check(true)["phase"], "ready");
    assert_eq!(w.server.seen().len(), 2);
}

#[test]
fn the_requests_carry_nothing_about_the_person_or_the_pc() {
    let w = World::new();
    let newer = w.newer();
    w.publish(&newer, SETUP, Some(&newer));
    w.check(true);
    w.download();
    let seen = w.server.seen();
    assert_eq!(seen.len(), 2);
    assert!(seen[0].starts_with("GET /latest.json HTTP/1.1\r\n"), "{}", seen[0]);
    assert!(seen[1].starts_with("GET /setup.exe HTTP/1.1\r\n"), "{}", seen[1]);
    for head in &seen {
        let mut names: Vec<String> = head.lines().skip(1).filter_map(|line| line.split_once(':')).map(|(name, _)| name.to_ascii_lowercase()).collect();
        names.sort();
        // No cookie, no referrer, no authorization, nothing that names the app's version.
        assert_eq!(names, ["accept", "host", "user-agent"], "{head}");
        assert!(head.to_ascii_lowercase().contains(&format!("user-agent: {}\r\n", AGENT.to_ascii_lowercase())), "{head}");
        for private in [w.running().to_string(), std::env::var("USERNAME").unwrap_or_default(), std::env::var("COMPUTERNAME").unwrap_or_default()] {
            assert!(private.len() < 3 || !head.to_ascii_lowercase().contains(&private.to_ascii_lowercase()), "{head}");
        }
    }
    assert!(!AGENT.chars().any(|c| c.is_ascii_digit()));
}

#[test]
fn the_same_or_an_older_version_is_never_offered() {
    let w = World::new();
    let running = w.running().to_string();
    // The very version that runs, validly signed.
    w.publish(&running, SETUP, Some(&running));
    let view = w.check(true);
    assert_eq!((view["phase"].as_str(), view["version"].as_str()), (Some("current"), None));
    assert_eq!(view["problem"], Value::Null);
    assert!(download(w.handle()).unwrap()["phase"] == "current");
    // An older one, validly signed.
    w.publish("0.0.1", SETUP, Some("0.0.1"));
    assert_eq!(w.check(true)["phase"], "current");
    // A pre-release of the version that runs is older than it.
    let pre = format!("{running}-beta.1");
    w.publish(&pre, SETUP, Some(&pre));
    assert_eq!(w.check(true)["phase"], "current");
    assert_eq!(w.server.seen().iter().filter(|head| head.contains("setup.exe")).count(), 0);
}

#[test]
fn a_file_that_was_changed_is_not_kept() {
    let w = World::new();
    let newer = w.newer();
    w.publish(&newer, SETUP, Some(&newer));
    // One byte differs from what was signed.
    let mut changed = SETUP.to_vec();
    changed[10] ^= 1;
    w.server.route("/setup.exe", ok(changed));
    assert_eq!(w.check(true)["phase"], "available");
    let view = w.download();
    assert_eq!(view["phase"], "available");
    assert_eq!(problem(&view), ("update_rejected", "The downloaded file did not pass the signature check, so it was not installed."));
    assert!(w.package().is_none());
    assert_eq!(view["received"], 0);
    // The offer stays, and the real file is taken at the next try.
    w.server.route("/setup.exe", ok(SETUP));
    assert_eq!(w.download()["phase"], "ready");
    assert_eq!(w.view()["problem"], Value::Null);
}

#[test]
fn a_file_signed_with_another_key_is_not_kept() {
    // The app trusts one key; the release is signed with another.
    let trusted = Key::new();
    let w = World::with(Key::new(), &trusted.public, false);
    let newer = w.newer();
    w.publish(&newer, SETUP, Some(&newer));
    assert_eq!(w.check(true)["phase"], "available");
    let view = w.download();
    assert_eq!((view["phase"].as_str().unwrap(), problem(&view).0), ("available", "update_rejected"));
    assert!(w.package().is_none());
    // A signature that is no signature at all.
    w.announce(&newer, "bm90IGEgc2lnbmF0dXJl", &w.server.url("/setup.exe"));
    w.check(true);
    assert_eq!(problem(&w.download()).0, "update_rejected");
    assert!(w.package().is_none());
}

#[test]
fn an_older_release_under_a_newer_number_is_not_kept() {
    let w = World::new();
    let newer = w.newer();
    // latest.json says "newer", but the file and its signature are those of 0.0.1.
    w.publish(&newer, SETUP, Some("0.0.1"));
    assert_eq!(w.check(true)["phase"], "available");
    let view = w.download();
    assert_eq!((view["phase"].as_str().unwrap(), problem(&view).0), ("available", "update_rejected"));
    assert!(w.package().is_none());
    // A signature that names no version (made without `--app-version`) is not enough either.
    w.publish(&newer, SETUP, None);
    w.check(true);
    assert_eq!(problem(&w.download()).0, "update_rejected");
    assert!(w.package().is_none());
}

#[test]
fn an_answer_that_is_huge_or_broken_changes_nothing() {
    let w = World::new();
    let newer = w.newer();
    let rejected = |reply: Reply| {
        w.server.route("/latest.json", reply);
        let view = w.check(true);
        assert_eq!(view["phase"], "idle");
        assert_eq!(view["version"], Value::Null);
        assert_eq!(view["checkedAt"], Value::Null);
        problem(&view).1.to_string()
    };
    let too_large = "The update is larger than this app accepts, so it was not downloaded.";
    let broken = "The update information from GitHub could not be used. Nothing was changed.";
    // Says its size: not read at all.
    assert_eq!(rejected(ok(vec![b' '; MANIFEST_LIMIT as usize + 1])), too_large);
    // Says no size and goes on and on: given up at the limit.
    assert_eq!(rejected(Reply::Bytes { status: 200, headers: vec![], body: vec![b' '; 3 * MANIFEST_LIMIT as usize], length: false }), too_large);
    assert_eq!(rejected(ok("<html>Sign in</html>")), broken);
    assert_eq!(rejected(ok("{\"version\":")), broken);
    assert_eq!(rejected(ok(json!({"version": newer, "platforms": {}}).to_string())), broken);
    assert_eq!(rejected(ok(json!({"version": newer, "platforms": {"linux-x86_64": {"signature": "x", "url": w.server.url("/setup.exe")}}}).to_string())), broken);
    assert_eq!(rejected(ok(json!({"version": "newest", "platforms": {"windows-x86_64": {"signature": "x", "url": w.server.url("/setup.exe")}}}).to_string())), broken);
    assert_eq!(rejected(Reply::Bytes { status: 500, headers: vec![], body: vec![], length: true }), "GitHub answered with an error. Try again later.");
    assert_eq!(rejected(Reply::Bytes { status: 204, headers: vec![], body: vec![], length: true }), "GitHub answered with an error. Try again later.");
    w.server.routes.lock().unwrap().remove("/latest.json");
    let view = w.check(true);
    assert_eq!(problem(&view), ("offline", "No published version was found on GitHub. Try again later."));
    // The setup file somewhere else than the site that was asked.
    w.announce(&newer, &w.key.sign(SETUP, Some(&newer)), "http://localhost:1/setup.exe");
    assert_eq!(problem(&w.check(true)).1, broken);
    w.announce(&newer, &w.key.sign(SETUP, Some(&newer)), "https://example.com/setup.exe");
    assert_eq!(problem(&w.check(true)).1, broken);
    assert_eq!(w.view()["phase"], "idle");
    // After all that a good answer is taken as usual.
    w.publish(&newer, SETUP, Some(&newer));
    let view = w.check(true);
    assert_eq!((view["phase"].as_str().unwrap(), view["problem"].clone()), ("available", Value::Null));
}

#[test]
fn a_setup_file_larger_than_the_limit_is_not_kept() {
    let w = World::new();
    let newer = w.newer();
    let big = vec![7u8; PACKAGE_LIMIT as usize + 4096];
    w.publish(&newer, &big, Some(&newer));
    w.check(true);
    let view = w.download();
    assert_eq!((view["phase"].as_str().unwrap(), problem(&view).1), ("available", "The update is larger than this app accepts, so it was not downloaded."));
    assert!(w.package().is_none());
    // The same without a size in the answer: stopped while it comes in.
    w.server.route("/setup.exe", Reply::Bytes { status: 200, headers: vec![], body: big, length: false });
    let view = w.download();
    assert_eq!(problem(&view).0, "update_rejected");
    assert!(w.package().is_none());
}

#[test]
fn without_a_network_a_check_by_hand_says_so_and_the_app_s_own_check_says_nothing() {
    // On Windows a refused connection can outlast the test's read timeout.
    // Drop a live connection so the transport failure is distinct from a stalled server.
    let w = World::new();
    w.server.route("/latest.json", Reply::Disconnect);
    let quiet = w.check(false);
    assert_eq!((quiet["phase"].as_str().unwrap(), quiet["problem"].clone(), quiet["checkedAt"].clone()), ("idle", Value::Null, Value::Null));
    let asked = w.check(true);
    assert_eq!(asked["phase"], "idle");
    assert_eq!(problem(&asked), ("offline", "GitHub could not be reached. Check your internet connection, then try again."));
    // The next check by itself leaves the answer of the check by hand where it is.
    let quiet = w.check(false);
    assert_eq!(problem(&quiet).0, "offline");
    assert_eq!(w.server.seen().len(), 3);
}

#[test]
fn what_was_found_stays_on_offer_when_a_later_check_fails() {
    let w = World::new();
    let newer = w.newer();
    w.publish(&newer, SETUP, Some(&newer));
    assert_eq!(w.check(false)["phase"], "available");
    w.server.route("/latest.json", Reply::Bytes { status: 500, headers: vec![], body: vec![], length: true });
    let view = w.check(false);
    assert_eq!((view["phase"].as_str().unwrap(), view["version"].as_str().unwrap(), view["problem"].clone()), ("available", newer.as_str(), Value::Null));
    let view = w.check(true);
    assert_eq!((view["phase"].as_str().unwrap(), problem(&view).0), ("available", "offline"));
}

#[test]
fn a_server_that_stops_answering_is_given_up() {
    let w = World::new();
    let newer = w.newer();
    w.server.route("/latest.json", Reply::Silent);
    let start = Instant::now();
    let view = w.check(true);
    assert_eq!(problem(&view), ("timeout", "GitHub took too long to answer. Try again later."));
    assert!(start.elapsed() < Duration::from_secs(5));
    // The download starts well and then nothing more comes.
    w.publish(&newer, SETUP, Some(&newer));
    w.server.route("/setup.exe", Reply::Slow { declared: Some(SETUP.len()), first: SETUP[..8].to_vec(), wait: Duration::from_secs(4), rest: SETUP[8..].to_vec() });
    w.check(true);
    let start = Instant::now();
    let view = w.download();
    assert_eq!((view["phase"].as_str().unwrap(), problem(&view).0), ("available", "timeout"));
    assert!(start.elapsed() < Duration::from_secs(4));
    assert!(w.package().is_none());
}

#[test]
fn cancel_ends_the_download_and_keeps_the_offer() {
    let w = World::new();
    let newer = w.newer();
    w.publish(&newer, SETUP, Some(&newer));
    w.server.route("/setup.exe", Reply::Slow { declared: Some(SETUP.len()), first: SETUP[..8].to_vec(), wait: Duration::from_millis(500), rest: SETUP[8..].to_vec() });
    w.check(true);
    assert_eq!(download(w.handle()).unwrap()["phase"], "downloading");
    // "Update now" twice starts one download.
    assert_eq!(download(w.handle()).unwrap()["phase"], "downloading");
    let moving = w.until("first bytes", |view| view["received"].as_u64() == Some(8));
    assert_eq!(moving["total"], SETUP.len());
    let view = cancel(w.handle());
    assert_eq!((view["phase"].as_str().unwrap(), view["problem"].clone(), view["received"].as_u64()), ("available", Value::Null, Some(0)));
    // The rest of the file arrives nowhere.
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(w.view()["phase"], "available");
    assert!(w.package().is_none());
    assert_eq!(w.view()["problem"], Value::Null);
    // And "Update now" works again.
    w.server.route("/setup.exe", ok(SETUP));
    assert_eq!(w.download()["phase"], "ready");
    assert_eq!(w.server.seen().iter().filter(|head| head.contains("setup.exe")).count(), 2);
}

#[test]
fn a_redirect_is_followed_only_inside_the_site() {
    let w = World::new();
    let newer = w.newer();
    w.publish(&newer, SETUP, Some(&newer));
    let manifest = w.server.routes.lock().unwrap()["/latest.json"].clone();
    // As GitHub does: the address answers with a redirect to the file.
    w.server.route("/real.json", manifest);
    w.server.route("/latest.json", redirect("/real.json"));
    assert_eq!(w.check(true)["phase"], "available");
    // To another host (the same server under another name): not followed.
    w.server.route("/latest.json", redirect(&format!("http://localhost:{}/real.json", w.server.port)));
    let view = w.check(true);
    assert_eq!(problem(&view).1, "The update information from GitHub could not be used. Nothing was changed.");
    assert!(!w.server.seen().iter().any(|head| head.to_ascii_lowercase().contains("host: localhost")));
    // In a circle: given up.
    w.server.route("/latest.json", redirect("/latest.json"));
    let before = w.server.seen().len();
    assert_eq!(problem(&w.check(true)).0, "update_rejected");
    assert!(w.server.seen().len() - before <= HOPS + 2);
    // The setup file redirected away from the site.
    w.server.route("/latest.json", redirect("/real.json"));
    w.server.route("/setup.exe", redirect(&format!("http://localhost:{}/setup.exe", w.server.port)));
    w.check(true);
    let view = w.download();
    assert_eq!((view["phase"].as_str().unwrap(), problem(&view).0), ("available", "update_rejected"));
    assert!(w.package().is_none());
}

#[test]
fn the_shipped_app_asks_only_github_over_https() {
    let config: Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
    let updater = &config["plugins"]["updater"];
    assert_eq!(updater["endpoints"], json!([ENDPOINT]));
    assert_eq!(updater["requireSignedVersion"], true);
    assert!(updater.get("dangerousInsecureTransportProtocol").is_none() && updater.get("dangerousAcceptInvalidCerts").is_none()
        && updater.get("dangerousAcceptInvalidHostnames").is_none() && updater.get("allowDowngrades").is_none());
    // The setup file is signed in a step of its own (docs/release.md): a local build needs no key.
    assert!(config["bundle"].get("createUpdaterArtifacts").is_none());
    // The window cannot reach the plugin: only the commands of update.rs.
    assert!(!include_str!("../capabilities/default.json").contains("updater"));

    let mut tauri: tauri::Config = serde_json::from_value(config.clone()).unwrap();
    let placeholder = updater["pubkey"] == NO_KEY;
    // Until the release key is set, the app has no source and never asks.
    assert_eq!(Source::of(&tauri).is_none(), placeholder);
    tauri.plugins.0.get_mut("updater").unwrap()["pubkey"] = json!("a-real-public-key");
    let source = Source::of(&tauri).unwrap();
    assert!(!source.local);
    assert_eq!(source.endpoint.as_str(), ENDPOINT);
    // An endpoint that is not GitHub over https gives no source at all.
    for endpoint in ["http://github.com/samykabu/clipcatcher/releases/latest/download/latest.json", "https://example.com/latest.json", "https://github.com:8443/x"] {
        let mut other = tauri.clone();
        other.plugins.0.get_mut("updater").unwrap()["endpoints"] = json!([endpoint]);
        assert!(Source::of(&other).is_none(), "{endpoint}");
    }
    let url = |text: &str| Url::parse(text).unwrap();
    for allowed in [ENDPOINT, "https://github.com/samykabu/clipcatcher/releases/download/v0.3.0/latest.json",
        "https://release-assets.githubusercontent.com/github-production-release-asset/1/2?sp=r", "https://objects.githubusercontent.com/x"] {
        assert!(source.hop(&url(allowed)), "{allowed}");
    }
    for refused in ["http://github.com/samykabu/clipcatcher/releases/latest/download/latest.json", "https://github.com.example.com/x",
        "https://examplegithubusercontent.com/x", "https://githubusercontent.com.example.org/x", "https://user@github.com/x", "https://github.com:444/x",
        "https://127.0.0.1/x", "file:///C:/latest.json", "https://gist.github.com/x", "https://api.github.com/x"] {
        assert!(!source.hop(&url(refused)), "{refused}");
    }
    assert!(source.download(&url("https://github.com/samykabu/clipcatcher/releases/download/v0.3.0/ClipCatcher_0.3.0_x64-setup.exe")));
    for refused in ["https://github.com/someone/else/releases/download/v9/setup.exe", "https://github.com/samykabu/clipcatcher/archive/x.exe",
        "https://objects.githubusercontent.com/samykabu/clipcatcher/releases/download/v1/setup.exe",
        "https://github.com/samykabu/clipcatcher/releases/download/../../../../someone/else/setup.exe",
        "https://github.com/samykabu/clipcatcher/releases/download/v1/setup.exe?x=1", "http://github.com/samykabu/clipcatcher/releases/download/v1/setup.exe"] {
        assert!(!source.download(&url(refused)), "{refused}");
    }
    // A test server is taken only on this PC, and only by `local`, which a release build does not have.
    assert!(Source::local("http://127.0.0.1:8000/latest.json", "k").is_some());
    assert!(Source::local("http://192.168.1.5:8000/latest.json", "k").is_none() && Source::local("https://127.0.0.1/latest.json", "k").is_none());
    // The only two ways to another source exist in debug builds alone.
    let text = include_str!("update.rs").replace("\r\n", "\n");
    assert_eq!(text.matches("option_env!").count(), 2);
    assert!(text.contains("#[cfg(debug_assertions)]\n        if let (Some(endpoint), Some(pubkey)) = (option_env!(\"CLIPPERFEED_UPDATE_TEST_ENDPOINT\"), option_env!(\"CLIPPERFEED_UPDATE_TEST_PUBKEY\"))"));
    assert!(text.contains("#[cfg(debug_assertions)]\n    pub(crate) fn local("));
    assert_eq!(text.matches("local: true").count(), 1);
    assert_eq!(text.matches("std::env::var").count(), 0);
}

#[test]
fn restart_to_update_is_refused_while_something_is_in_the_way_and_changes_nothing() {
    let w = World::new();
    let newer = w.newer();
    w.publish(&newer, SETUP, Some(&newer));
    let said = |error: ClipError| json!(error);
    let fine = || Ok::<_, ()>("written");
    // Nothing is downloaded yet.
    w.check(true);
    assert_eq!(said(prepare(w.handle(), vec![], fine).unwrap_err())["code"], "conflict");
    assert_eq!(w.download()["phase"], "ready");
    // Work that must not be cut off is named.
    let refused = said(prepare(w.handle(), vec!["migration", "pdf"], fine).unwrap_err());
    assert_eq!(refused["code"], "vault_busy");
    assert_eq!(refused["message"], "A vault's files are being converted. A PDF is being prepared. Update when that is done.");
    assert_eq!(refused["detail"], json!({"kind":"busy","blockers":["migration","pdf"]}));
    assert_eq!(said(busy(&["saving"]))["message"], "Something is still being saved. Update when that is done.");
    assert_eq!(said(busy(&["folder"]))["message"], "A folder is being protected or unprotected. Update when that is done.");
    // A lock or a switch that runs owns the session.
    let catalog = w.app.state::<Catalog>();
    let turn = catalog.privacy.turn().unwrap();
    assert_eq!(said(prepare(w.handle(), vec![], fine).unwrap_err())["message"], "A vault is being locked or opened. Update when that is done.");
    drop(turn);
    // An unsaved draft: the window answers the last question with "something could not be written".
    let flush = Arc::new(flush::Flush::default());
    flush.done(None, false, false);
    let window = flush.clone();
    let asked = |anyway: bool| {
        let window = window.clone();
        let (answer, token) = flush.ask(flush::HEARD, flush::WRITE, move |token| {
            std::thread::spawn(move || {
                window.done(Some(token), true, false);
                window.done(Some(token), false, true);
            });
            true
        });
        flush.end(token);
        if flush::held(answer, anyway) { Err(()) } else { Ok(answer) }
    };
    let refused = said(prepare(w.handle(), vec![], || asked(false)).unwrap_err());
    assert_eq!(refused["detail"], json!({"kind":"busy","blockers":["unsaved"]}));
    assert_eq!(refused["message"], "Some changes could not be saved. Save or discard them, then try again.");
    // Every refusal left the app as it was: the file is still ready, and nothing is on its way out.
    assert_eq!(w.view()["phase"], "ready");
    assert!(w.app.state::<Updates>().lock().leaving.is_none());
    assert_eq!(catalog.kept(STARTED).unwrap(), None);
    // "Close anyway" goes on. From here the app would close and start the setup file.
    assert_eq!(prepare(w.handle(), vec![], || asked(true)).unwrap(), flush::Answer::Unsaved);
    assert_eq!(w.view()["phase"], "installing");
    assert_eq!(catalog.kept(STARTED).unwrap().as_deref(), Some(newer.as_str()));
    let updates = w.app.state::<Updates>();
    let leaving = updates.lock().leaving.take().unwrap();
    assert_eq!((leaving.0.version.as_str(), leaving.1.as_slice()), (newer.as_str(), SETUP));
    // The plugin checks the file once more before it would write it: the file that leaves is the signed one.
    leaving.0.verify(&leaving.1).unwrap();
    assert!(leaving.0.verify(b"MZ another file").is_err());
}

#[test]
fn a_separate_copy_checks_only_by_hand_and_never_installs() {
    let key = Key::new();
    let trusted = key.public.clone();
    let w = World::with(key, &trusted, true);
    let newer = w.newer();
    w.publish(&newer, SETUP, Some(&newer));
    assert_eq!(w.view()["mode"], "separate");
    // It never asks by itself: `begin` starts no timer.
    begin(w.handle());
    std::thread::sleep(Duration::from_millis(100));
    assert!(w.server.seen().is_empty());
    // "Check now" answers.
    assert_eq!(w.check(true)["phase"], "available");
    let refused = json!(download(w.handle()).unwrap_err());
    assert_eq!((refused["code"].as_str().unwrap(), refused["message"].as_str().unwrap()),
        ("unsupported", "A separate copy does not update the app. Update from the app you start normally."));
    assert_eq!(json!(prepare(w.handle(), vec![], || Ok::<_, ()>(())).unwrap_err())["code"], "unsupported");
    assert_eq!(w.view()["phase"], "available");
    assert_eq!(w.server.seen().len(), 1);
}

#[test]
fn a_build_without_the_release_key_never_asks_and_says_why() {
    let data = tempfile::tempdir().unwrap();
    let app = app(None, false, data.path());
    begin(app.handle());
    assert_eq!(app.state::<Updates>().view()["mode"], "unavailable");
    let quiet = tauri::async_runtime::block_on(check(app.handle(), false));
    assert_eq!((quiet["phase"].as_str().unwrap(), quiet["problem"].clone()), ("idle", Value::Null));
    let asked = tauri::async_runtime::block_on(check(app.handle(), true));
    assert_eq!(problem(&asked), ("unsupported", "This build cannot update itself. Get new versions from the release page."));
}

#[test]
fn an_update_that_did_not_finish_is_said_at_the_next_start_and_only_once() {
    let data = tempfile::tempdir().unwrap();
    let first = app(None, false, data.path());
    first.state::<Catalog>().keep(STARTED, Some("99.0.0")).unwrap();
    begin(first.handle());
    assert_eq!(problem(&first.state::<Updates>().view()),
        ("update_rejected", "The last update did not finish. The version you have still works. You can try again."));
    assert_eq!(first.state::<Catalog>().kept(STARTED).unwrap(), None);
    drop(first);
    let second = app(None, false, data.path());
    begin(second.handle());
    assert_eq!(second.state::<Updates>().view()["problem"], Value::Null);
    // The update worked: the version that was started is the one that runs.
    second.state::<Catalog>().keep(STARTED, Some(crate::whats_new::CURRENT)).unwrap();
    begin(second.handle());
    assert_eq!(second.state::<Updates>().view()["problem"], Value::Null);
    assert_eq!(second.state::<Catalog>().kept(STARTED).unwrap(), None);
}

#[test]
fn later_takes_the_mark_away_for_that_version_only() {
    let w = World::new();
    let newer = w.newer();
    w.publish(&newer, SETUP, Some(&newer));
    let offered = w.check(false);
    assert_eq!(offered["version"], newer, "{offered}");
    assert_eq!(offered["later"], false);
    assert_eq!(later(w.handle())["later"], true);
    // The same version found again: still put off.
    assert_eq!(w.check(false)["later"], true);
    // A newer one is new again.
    let mut next = w.running();
    next.major += 1;
    w.publish(&next.to_string(), SETUP, Some(&next.to_string()));
    let view = w.check(false);
    assert_eq!((view["version"].as_str().unwrap(), view["later"].as_bool().unwrap()), (next.to_string().as_str(), false));
}

#[test]
fn notes_from_outside_are_plain_text_of_limited_length() {
    assert_eq!(tidy(None), "");
    assert_eq!(tidy(Some("  - One.\r\n- Two.\u{7}\u{1b}[31m \n")), "- One.\n- Two.[31m");
    assert_eq!(tidy(Some(&"é".repeat(NOTES_LIMIT * 2))).chars().count(), NOTES_LIMIT);
}

#[test]
fn the_automatic_check_follows_the_setting() {
    let data = tempfile::tempdir().unwrap();
    let app = app(None, false, data.path());
    assert!(automatic(app.handle()));
    crate::catalog::app_settings(&app.state::<Catalog>(), "app_settings_set", &json!({"change":{"updateCheck":false}}), false, Ok).unwrap();
    assert!(!automatic(app.handle()));
}
