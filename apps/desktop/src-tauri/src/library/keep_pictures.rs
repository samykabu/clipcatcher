//! "Keep pictures in the vault": after a new clip is saved, its web pictures
//! are copied beside it and the text points at the copies, so the clip reads
//! offline. The save never waits for this, and nothing here is logged.
use super::*;
use serde_json::{json, Value};
use std::ops::Range;

/// Web pictures asked for on behalf of one clip.
const MAX_KEPT: usize = 40;

/// A picture of a clip that is still on the web.
pub(crate) struct WebPicture {
    /// Where the destination of `![alt](http…)` is written, or the whole link of an older clip.
    pub(crate) span: Range<usize>,
    /// The address itself, without the escapes it is written with.
    pub(crate) address: String,
    /// An older clip's `[file name](http…)`, which the reader shows as the picture.
    link: bool,
}

/// The web pictures of a clip's text, in the order they stand in it.
pub(crate) fn web_pictures(markdown: &str) -> Vec<WebPicture> {
    use clipperfeed_core::web_page::{destinations, picture_links};
    let mut found: Vec<_> = destinations(markdown, true).into_iter().map(|spot| (spot, false))
        .chain(picture_links(markdown).into_iter().map(|spot| (spot, true)))
        .filter(|((_, address), _)| address.starts_with("https://") || address.starts_with("http://"))
        .map(|((span, address), link)| WebPicture { span, address, link })
        .collect();
    found.sort_unstable_by_key(|picture| picture.span.start);
    found
}

/// The session a piece of work began in. Work stops once it is over.
#[derive(Clone, Copy)]
pub(crate) struct Session(Option<i64>);

impl Session {
    fn of(state: &AppState) -> Self {
        use tauri::Manager;
        Self(state.ui.0.get().and_then(|app| app.try_state::<crate::catalog::Catalog>().map(|c| c.session_epoch())))
    }

    /// False once the vault was locked, closed or switched.
    fn open(self, state: &AppState) -> bool {
        use tauri::Manager;
        !state.feed.stop.is_cancelled()
            && state.ui.0.get().and_then(|app| app.try_state::<crate::catalog::Catalog>())
                .is_none_or(|c| !c.locked() && Some(c.session_epoch()) == self.0)
    }
}

/// A clip as it was read, with the pictures that could be fetched for it.
pub(crate) struct Fetched {
    id: String,
    revision: VaultRevision,
    session: Session,
    pictures: Vec<(String, Picture)>,
    /// Web pictures that could not be fetched, and those beyond `MAX_KEPT` that were not asked for.
    failed: usize,
    left: usize,
}

/// Why nothing was brought in.
#[derive(Debug, PartialEq)]
pub(crate) enum Stop {
    /// The vault does not keep pictures, or web pictures are switched off for the whole app.
    Off,
    /// The vault was locked, closed or switched.
    Closed,
    Missing,
    ReadOnly,
    /// The clip is not the one that was read.
    Changed,
    Failed,
}

impl From<Stop> for ClipError {
    fn from(stop: Stop) -> Self {
        match stop {
            Stop::Off => ClipError::new("unsupported", "Pictures from the web are switched off in Settings."),
            Stop::Closed => crate::catalog::changed(),
            Stop::Missing => ClipError::new("not_found", "Item no longer available."),
            Stop::ReadOnly => ClipError::new("vault_read_only", "This clip can only be read."),
            Stop::Changed => ClipError::new("conflict", "The item changed. Read it again."),
            Stop::Failed => ClipError::new("storage_failure", "The pictures could not be written."),
        }
    }
}

/// Bring the web pictures of a clip that was just saved into the vault, away from the caller.
pub(crate) fn start(state: &AppState, clip_id: &str) {
    let (state, id) = (state.clone(), clip_id.to_owned());
    tauri::async_runtime::spawn(async move {
        keep(state, id).await;
    });
}

pub(crate) async fn keep(state: AppState, id: String) -> Option<()> {
    let fetched = fetch(&state, &id).await?;
    tauri::async_runtime::spawn_blocking(move || {
        let done = store(&state, fetched);
        if done.is_some() {
            state.ui.changed("clips");
        }
        done
    }).await.ok()?
}

/// "Get pictures": the person asks for the web pictures of a clip, whatever the vault's setting says.
/// The clip must still be the one the window shows (`expectedRevision`), as for any edit of it.
pub(crate) async fn get(state: AppState, request: Value) -> Result<Value, ClipError> {
    let id = request["id"].as_str().filter(|id| !id.is_empty())
        .ok_or_else(|| ClipError::new("invalid_input", "Check the supplied details."))?.to_owned();
    let expected = request["expectedRevision"].clone();
    let fetched = gather(&state, &id, Some(expected.clone())).await?;
    let (failed, left) = (fetched.failed, fetched.left);
    if fetched.pictures.is_empty() {
        return Ok(json!({"kept":0,"failed":failed,"left":left,"revision":expected}));
    }
    let (kept, revision) = tauri::async_runtime::spawn_blocking(move || write(&state, fetched))
        .await.map_err(ClipError::other)??;
    Ok(json!({"kept":kept.0,"failed":failed + kept.1,"left":left,"revision":documents::revision(&revision)}))
}

/// Read the clip and download its pictures through the guarded store. Nothing is written.
pub(crate) async fn fetch(state: &AppState, id: &str) -> Option<Fetched> {
    gather(state, id, None).await.ok().filter(|fetched| !fetched.pictures.is_empty())
}

/// `asked`: the person asked for this clip at this revision. Without it the vault's setting decides.
async fn gather(state: &AppState, id: &str, asked: Option<Value>) -> Result<Fetched, Stop> {
    let session = Session::of(state);
    let (reader, clip) = (state.clone(), id.to_owned());
    let (markdown, revision, unwritten) = tauri::async_runtime::spawn_blocking(move || {
        if !session.open(&reader) {
            return Err(Stop::Closed);
        }
        // Web pictures are switched off for the whole app: none is asked for here either.
        if !reader.library.store.preferences().map_err(|_| Stop::Failed)?.pictures
            || asked.is_none() && documents::settings(&reader).map_err(|_| Stop::Failed)?["keepPictures"] != true
        {
            return Err(Stop::Off);
        }
        let unwritten = super::unwritten(&reader);
        let vault = reader.vault.lock().map_err(|_| Stop::Closed)?;
        let doc = services::read_clip(&vault, &clip).map_err(|_| Stop::Missing)?;
        let unwritten = unwritten || doc.sealed;
        if doc.read_only {
            return Err(Stop::ReadOnly);
        }
        if let Some(expected) = asked {
            // A note the app did not make has no folder of its own and is never changed.
            let rows = reader.library.rows(&vault).map_err(|_| Stop::Failed)?;
            if rows.iter().find(|row| row.id == clip).is_none_or(|row| row.folder.is_none()) {
                return Err(Stop::ReadOnly);
            }
            if expected != documents::revision(&doc.revision) {
                return Err(Stop::Changed);
            }
        }
        Ok((doc.markdown, doc.revision, unwritten))
    }).await.map_err(|_| Stop::Closed)??;
    let mut asked = BTreeSet::new();
    let mut fetched = Fetched { id: id.to_owned(), revision, session, pictures: Vec::new(), failed: 0, left: 0 };
    for WebPicture { address, .. } in web_pictures(&markdown) {
        if !asked.insert(address.clone()) {
            continue;
        }
        if asked.len() > MAX_KEPT {
            fetched.left += 1;
            continue;
        }
        if !session.open(state) {
            return Err(Stop::Closed);
        }
        let result = tokio::select! {
            _ = state.feed.stop.cancelled() => return Err(Stop::Closed),
            result = super::clip_picture(state, &address, unwritten) => result,
        };
        match result {
            Some(picture) => fetched.pictures.push((address, picture)),
            None => fetched.failed += 1,
        }
    }
    Ok(fetched)
}

/// Write the pictures beside the clip and point its text at them, unless the
/// clip changed or the session ended meanwhile. The vault stays held from the
/// check to the last write, and closing a session waits for it.
pub(crate) fn store(state: &AppState, fetched: Fetched) -> Option<()> {
    write(state, fetched).ok().filter(|(kept, _)| kept.0 > 0).map(|_| ())
}

/// How many pictures were kept and how many could not be written, with the clip's revision after it.
fn write(state: &AppState, fetched: Fetched) -> Result<((usize, usize), VaultRevision), Stop> {
    let vault = state.vault.lock().map_err(|_| Stop::Closed)?;
    if !fetched.session.open(state) {
        return Err(Stop::Closed);
    }
    let id = &fetched.id;
    let doc = services::read_clip(&vault, id).map_err(|_| Stop::Missing)?;
    if doc.read_only {
        return Err(Stop::ReadOnly);
    }
    if doc.revision != fetched.revision {
        return Err(Stop::Changed);
    }
    let rows = state.library.rows(&vault).map_err(|_| Stop::Failed)?;
    let folder = rows.iter().find(|row| &row.id == id).ok_or(Stop::Missing)?.folder.clone().ok_or(Stop::ReadOnly)?;
    let mut saved = Vec::new();
    let mut targets = HashMap::new();
    for (address, picture) in &fetched.pictures {
        let Some(ext) = clipperfeed_core::vault::picture_suffix(picture.mime) else { continue };
        let target = format!("{}.{}", uuid::Uuid::new_v4(), ext);
        // Sealed like the clip itself in an encrypted vault. One that cannot be written keeps its web address.
        if let Ok(path) = vault.save_attachment(&folder, &target, &picture.bytes) {
            saved.push(path);
            targets.insert(address.as_str(), target);
        }
    }
    let lost = fetched.pictures.len() - targets.len();
    if targets.is_empty() {
        return Ok(((0, lost), doc.revision));
    }
    let mut body = doc.markdown.clone();
    for picture in web_pictures(&doc.markdown).into_iter().rev() {
        if let Some(target) = targets.get(picture.address.as_str()) {
            let written = if picture.link { format!("![]({target})") } else { target.clone() };
            body.replace_range(picture.span, &written);
        }
    }
    let edited = serde_json::from_value(json!({"id":id,"expected_relative_path":doc.card.relative_path,"expected_revision":doc.revision,"body":body,"properties":{}})).ok()
        .and_then(|request| services::edit_clip(&vault, request, Some(&*state.classifier.lock().ok()?)).ok());
    let Some(edited) = edited else {
        // The text was not changed, so nothing points at these copies.
        for path in saved {
            let _ = std::fs::remove_file(path);
        }
        return Err(Stop::Failed);
    };
    state.library.vault_changed();
    if let Ok(store) = state.bridge_operations.lock() {
        let _ = store.pictures_saved(id, &fetched.revision.content_hash, &edited.revision.content_hash);
    }
    // A copy filed from the Reader can still be undone after this change.
    if let Ok(mut filed) = state.library.filed.lock() {
        if filed.get(id) == Some(&fetched.revision) {
            filed.insert(id.clone(), edited.revision.clone());
        }
    }
    Ok(((targets.len(), lost), edited.revision))
}

/// A local web server for tests: a small PNG for addresses with `good` in them, a page of text for the rest.
#[cfg(test)]
pub(crate) mod fixture {
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    pub(crate) const CANARY: &[u8] = b"KeptPictureCanary31415";
    pub(crate) const PNG: &[u8] = b"\x89PNG\r\n\x1a\nKeptPictureCanary31415";

    /// The address of the server and how many requests it has answered.
    pub(crate) fn serve() -> (String, Arc<AtomicUsize>) {
        let (web, hits, _) = serve_seen();
        (web, hits)
    }

    /// The same, with the paths that were asked for.
    pub(crate) fn serve_seen() -> (String, Arc<AtomicUsize>, Arc<std::sync::Mutex<Vec<String>>>) {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let paths = Arc::clone(&seen);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let web = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&hits);
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut request = [0; 2048];
                let size = stream.read(&mut request).unwrap_or(0);
                count.fetch_add(1, Ordering::SeqCst);
                if let Some(path) = String::from_utf8_lossy(&request[..size]).split(' ').nth(1) {
                    paths.lock().unwrap().push(path.to_owned());
                }
                if request[..size].starts_with(b"GET /huge") {
                    let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: 999999999\r\n\r\n");
                    continue;
                }
                let good = String::from_utf8_lossy(&request[..size]).lines().next().is_some_and(|line| line.contains("good"));
                let body: &[u8] = if good { PNG } else { b"<svg onload=alert(1)>" };
                let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(body);
            }
        });
        (web, hits, seen)
    }

    /// True when a file under `dir` holds `needle` as it is.
    pub(crate) fn holds(dir: &std::path::Path, needle: &[u8]) -> bool {
        std::fs::read_dir(dir).unwrap().flatten().any(|entry| {
            let path = entry.path();
            if path.is_dir() {
                holds(&path, needle)
            } else {
                std::fs::read(&path).is_ok_and(|bytes| bytes.windows(needle.len()).any(|part| part == needle))
            }
        })
    }

    #[test]
    fn review_code_is_literal() {
        let text = "~~~md\n![a](https://e.org/a)\n~~~\n\n\u{60}![b](https://e.org/b)\u{60}\n\n![c](https://e.org/c)";
        let found: Vec<_> = super::web_pictures(text).into_iter().map(|spot| spot.address).collect();
        assert_eq!(found, ["https://e.org/c"]);
    }

    #[test]
    fn web_pictures_are_found_where_they_stand() {
        let text = "a ![one](https://e.org/a_(1).png) [link](https://e.org/l) ![two](<http://e.org/b c.png> \"t\") ![in](pic.png) ![al\\]t [x]]( https://e.org/c.png 'q') ![no] (https://e.org/d.png)";
        let found: Vec<_> = super::web_pictures(text).into_iter().map(|spot| spot.address).collect();
        assert_eq!(found, ["https://e.org/a_(1).png", "http://e.org/b c.png", "https://e.org/c.png"]);
        assert!(super::web_pictures("![open [ never closed").is_empty());
    }

    /// The forms a Medium picture has been written in: by the extension now and at 0.1.0, by hand, by other tools.
    #[test]
    fn the_address_is_the_unescaped_one_and_the_whole_written_destination_is_its_place() {
        let m = "https://miro.medium.com/v2/resize:fit:1400/format:webp/";
        for (written, address) in [
            ("1*Ab_C-d3.png", "1*Ab_C-d3.png"),
            ("0*xY_z-12.jpeg", "0*xY_z-12.jpeg"),
            ("1*a%28b%29_c.png", "1*a%28b%29_c.png"),
            ("1*a\\(b\\)_c.png", "1*a(b)_c.png"),
            ("1*a(b)_c.png", "1*a(b)_c.png"),
            ("1%2AAb_C.png", "1%2AAb_C.png"),
            ("1\\*q\\_r.png?q=20&amp;w=3", "1*q_r.png?q=20&w=3"),
            ("1*q_r.png?q=20&w=3", "1*q_r.png?q=20&w=3"),
        ] {
            for (open, close) in [("", ""), ("<", ">"), ("", " \"t\""), (" <", "> 't (x)'")] {
                let text = format!("a\n\n![]({open}{m}{written}{close})\n\n*Image: [Lab](https://lab.example/n)*");
                let found = super::web_pictures(&text);
                assert_eq!(found.len(), 1, "{text}");
                assert_eq!(found[0].address, format!("{m}{address}"), "{text}");
                assert_eq!(&text[found[0].span.clone()], format!("{m}{written}"), "{text}");
            }
        }
        // 0.1.0 of the extension: a link labelled with the file name, alone in its paragraph.
        let text = format!("Press enter\n\n  [1\\*a(b)\\_c.png]({m}1*a\\(b\\)_c.png)\n\nSee [x.png](https://e.org/x.png) here.\n\n[other](https://e.org/y.png)\n\n[y%20z.JPG](<https://e.org/y%20z.JPG?w=1> \"t\")");
        let found = super::web_pictures(&text);
        assert_eq!(found.iter().map(|p| p.address.as_str()).collect::<Vec<_>>(), [&format!("{m}1*a(b)_c.png"), "https://e.org/y%20z.JPG?w=1"]);
        assert_eq!(&text[found[0].span.clone()], format!("[1\\*a(b)\\_c.png]({m}1*a\\(b\\)_c.png)"));
        assert!(found[0].link && text[found[1].span.clone()].ends_with("\"t\")"));
    }
}
