//! Pictures from feeds and clips. The app downloads them through the guarded
//! client, checks that they really are pictures and keeps a copy on disk, so
//! the window itself never contacts a remote address.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, atomic::{AtomicU64, Ordering}};
use std::time::{Duration, Instant, SystemTime};

use sha2::{Digest, Sha256};

use crate::net::{HttpClient, NetworkAccess};
use crate::{Error, Result};

pub const MAX_PICTURE_BYTES: usize = 8 * 1024 * 1024;
const MAX_CACHE_BYTES: u64 = 512 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(20);
const RETRY_AFTER: Duration = Duration::from_secs(600);
/// For an encrypted vault, and for a picture asked for with `get_unwritten`, nothing is written to disk;
/// this many bytes of pictures are remembered while the vault is open.
const MAX_MEMORY_BYTES: usize = 64 * 1024 * 1024;

/// A picture ready to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub mime: &'static str,
    pub bytes: Vec<u8>,
}

impl Picture {
    /// Only raster bytes may reach the webview or picture cache.
    pub fn for_display(bytes: Vec<u8>) -> Option<Self> {
        use resvg::{tiny_skia, usvg};
        if let Some(mime) = picture_type(&bytes) {
            return Some(Self { mime, bytes });
        }
        if bytes.len() > 1024 * 1024 {
            return None;
        }
        let svg = std::str::from_utf8(&bytes).ok()?;
        if !svg.contains("<svg") || svg.contains("<!DOCTYPE") {
            return None;
        }
        static FONTS: std::sync::LazyLock<usvg::FontdbResolver> = std::sync::LazyLock::new(|| {
            usvg::FontdbResolver::new(|| {
                let mut db = usvg::fontdb::Database::new();
                db.load_system_fonts();
                db
            })
        });
        let resolvers = usvg::Resolvers {
            font: &*FONTS,
            image_href: usvg::ImageHrefResolver {
                // Badges embed their icons as data URLs. Never resolve file paths.
                resolve_string: Box::new(|_, _, _| None),
                ..Default::default()
            },
        };
        let tree = usvg::Tree::from_str(svg, &usvg::Options::default(), &resolvers).ok()?;
        let size = tree.size().to_int_size();
        let (w, h) = (size.width(), size.height());
        if w > 4096 || h > 4096 || w * h > 4_194_304 || tree.root().children().is_empty() {
            return None;
        }
        let mut pixmap = tiny_skia::Pixmap::new(w, h)?;
        resvg::render(&tree, tiny_skia::Transform::identity(), &mut pixmap.as_mut());
        let bytes = pixmap.encode_png().ok()?;
        (bytes.len() <= MAX_PICTURE_BYTES).then_some(Self { mime: "image/png", bytes })
    }
}

/// The type of a raster picture by its first bytes.
pub fn picture_type(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [b'B', b'M', ..] if bytes.len() > 26 => Some("image/bmp"),
        [0, 0, 1, 0, ..] => Some("image/x-icon"),
        _ if bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" => Some("image/webp"),
        _ if is_avif(bytes) => Some("image/avif"),
        _ => None,
    }
}

/// AVIF names itself in the opening box, as its main brand or as one it is compatible with.
fn is_avif(bytes: &[u8]) -> bool {
    if bytes.len() < 16 || &bytes[4..8] != b"ftyp" {
        return false;
    }
    let end = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    bytes[8..end.clamp(12, bytes.len().min(256))].chunks_exact(4).enumerate()
        .any(|(at, brand)| at != 1 && matches!(brand, b"avif" | b"avis"))
}

pub struct PictureStore {
    dir: PathBuf,
    client: HttpClient,
    generation: AtomicU64,
    downloads: tokio::sync::Semaphore,
    failed: Mutex<HashMap<String, Instant>>,
    /// Pictures that must not be on disk, oldest first. Gone when the vault closes or locks (`forget`).
    memory: Mutex<Vec<(String, Picture)>>,
}

impl PictureStore {
    pub fn open(dir: &Path) -> Result<Self> {
        Self::open_with(dir, NetworkAccess::Public)
    }

    /// `open` with the network rule named; anything but `Public` is for tests with a local server.
    pub fn open_with(dir: &Path, access: NetworkAccess) -> Result<Self> {
        std::fs::create_dir_all(dir).map_err(|e| Error::io(dir, e))?;
        Ok(Self {
            dir: dir.into(),
            client: HttpClient::new(access, 5)?,
            generation: Default::default(),
            downloads: tokio::sync::Semaphore::new(8),
            failed: Default::default(),
            memory: Default::default(),
        })
    }

    fn file(&self, url: &str) -> PathBuf {
        let name: String = Sha256::digest(url).iter().map(|byte| format!("{byte:02x}")).collect();
        self.dir.join(name)
    }

    /// A clip was protected after its picture was cached.
    pub fn discard(&self, url: &str) -> Result<()> {
        let _guard = self.memory.lock().unwrap_or_else(|e| e.into_inner());
        self.generation.fetch_add(1, Ordering::AcqRel);
        let path = self.file(url);
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(Error::io(path,e)),
        }
    }

    fn sealed(&self) -> bool {
        crate::storage::vault_encrypted(&self.dir.with_file_name("vault.db"))
    }

    fn stored(&self, url: &str) -> Option<Picture> {
        if let Some((_, picture)) = self.memory.lock().ok()?.iter().find(|(known, _)| known == url) {
            return Some(picture.clone());
        }
        if self.sealed() {
            return None;
        }
        let bytes = std::fs::read(self.file(url)).ok()?;
        Some(Picture { mime: picture_type(&bytes)?, bytes })
    }

    /// The stored copy, or a new download. Errors never carry the address.
    pub async fn get(&self, url: &str) -> Result<Picture> {
        self.fetch(url, false).await
    }

    /// `get` for a picture that must leave nothing on disk, whatever the vault: neither its bytes nor
    /// a name made from its address. It is remembered in memory like the pictures of an encrypted vault.
    pub async fn get_unwritten(&self, url: &str) -> Result<Picture> {
        self.fetch(url, true).await
    }

    /// The vault locks or closes: what was remembered goes, and a download still on its way is not kept.
    pub fn forget(&self) {
        self.downloads.close();
        self.clear_memory();
    }

    /// A protected folder locked. Outstanding downloads cannot refill the cache.
    pub fn clear_memory(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut memory) = self.memory.lock() {
            memory.clear();
        }
        if let Ok(mut failed) = self.failed.lock() {
            failed.clear();
        }
    }

    async fn fetch(&self, url: &str, unwritten: bool) -> Result<Picture> {
        let generation = self.generation.load(Ordering::Acquire);
        let refused = |reason: &str| Error::NotSupported(format!("picture: {reason}"));
        if self.downloads.is_closed() {
            return Err(refused("closing"));
        }
        if let Some(picture) = self.stored(url) {
            return Ok(picture);
        }
        let failed_recently = |failed: &HashMap<String, Instant>| {
            failed.get(url).is_some_and(|at| at.elapsed() < RETRY_AFTER)
        };
        if self.failed.lock().is_ok_and(|failed| failed_recently(&failed)) {
            return Err(refused("unavailable"));
        }
        let _slot = self.downloads.acquire().await.map_err(|_| refused("closing"))?;
        // Another request may have finished the same download while this one waited.
        if let Some(picture) = self.stored(url) {
            return Ok(picture);
        }
        let result = tokio::time::timeout(TIMEOUT, self.download(url)).await
            .unwrap_or_else(|_| Err(refused("timed out")));
        match &result {
            Ok(picture) => {
                if unwritten || self.sealed() {
                    let mut memory = self.memory.lock().map_err(|_| refused("closing"))?;
                    // Checked with the memory held: `forget` empties it after closing.
                    if self.downloads.is_closed() || self.generation.load(Ordering::Acquire) != generation {
                        return Err(refused("closing"));
                    }
                    memory.push((url.to_owned(), picture.clone()));
                    let mut total: usize = memory.iter().map(|(_, kept)| kept.bytes.len()).sum();
                    while total > MAX_MEMORY_BYTES && memory.len() > 1 {
                        total -= memory.remove(0).1.bytes.len();
                    }
                    return result;
                }
                // Serialize publication with discard when a clip becomes protected.
                let _guard = self.memory.lock().map_err(|_| refused("closing"))?;
                if self.downloads.is_closed() || self.generation.load(Ordering::Acquire) != generation {
                    return Err(refused("closing"));
                }
                let part = self.file(url).with_extension("part");
                if std::fs::write(&part, &picture.bytes).is_ok() {
                    let _ = std::fs::rename(&part, self.file(url));
                }
            }
            Err(_) => {
                if let Ok(mut failed) = self.failed.lock() {
                    if !self.downloads.is_closed() && self.generation.load(Ordering::Acquire) == generation {
                        failed.retain(|_, at| at.elapsed() < RETRY_AFTER);
                        failed.insert(url.to_owned(), Instant::now());
                    }
                }
            }
        }
        result
    }

    async fn download(&self, url: &str) -> Result<Picture> {
        use futures_util::StreamExt;
        let refused = |reason: &str| Error::NotSupported(format!("picture: {reason}"));
        let response = self.client.get(url)?
            .header("accept", "image/avif,image/webp,image/png,image/jpeg,image/gif,image/svg+xml,*/*;q=0.5")
            .send().await.map_err(|_| refused("unreachable"))?;
        if !response.status().is_success() {
            return Err(refused("not found"));
        }
        if response.content_length().is_some_and(|length| length > MAX_PICTURE_BYTES as u64) {
            return Err(refused("too large"));
        }
        let mut bytes = Vec::new();
        let mut body = response.bytes_stream();
        while let Some(chunk) = body.next().await {
            bytes.extend_from_slice(&chunk.map_err(|_| refused("interrupted"))?);
            if bytes.len() > MAX_PICTURE_BYTES {
                return Err(refused("too large"));
            }
        }
        Picture::for_display(bytes).ok_or_else(|| refused("not a picture"))
    }

    /// Drop the oldest copies once the folder is over its limit.
    pub fn trim(&self) {
        self.trim_to(MAX_CACHE_BYTES);
    }

    fn trim_to(&self, limit: u64) {
        let Ok(entries) = std::fs::read_dir(&self.dir) else { return };
        let mut files: Vec<(SystemTime, u64, PathBuf)> = entries.flatten().filter_map(|entry| {
            let meta = entry.metadata().ok().filter(|meta| meta.is_file())?;
            Some((meta.modified().ok()?, meta.len(), entry.path()))
        }).collect();
        let mut total: u64 = files.iter().map(|file| file.1).sum();
        files.sort();
        for (_, size, path) in files {
            if total <= limit {
                break;
            }
            if std::fs::remove_file(path).is_ok() {
                total -= size;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n rest";

    fn serve(body: &'static [u8]) -> (String, Arc<AtomicUsize>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/p", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&hits);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let _ = stream.read(&mut [0; 2048]);
                count.fetch_add(1, Ordering::SeqCst);
                let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: image/png\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(body);
            }
        });
        (url, hits)
    }

    #[tokio::test]
    async fn a_picture_is_downloaded_once_and_then_read_from_disk() {
        let dir = tempfile::tempdir().unwrap();
        let store = PictureStore::open_with(dir.path(), NetworkAccess::Any).unwrap();
        let (url, hits) = serve(PNG);
        let first = store.get(&url).await.unwrap();
        assert_eq!((first.mime, first.bytes.as_slice()), ("image/png", PNG));
        assert_eq!(store.get(&url).await.unwrap(), first);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        store.trim_to(0);
        assert!(store.stored(&url).is_none());
    }

    #[tokio::test]
    async fn a_picture_that_must_not_be_written_is_remembered_and_leaves_the_disk_alone() {
        let dir = tempfile::tempdir().unwrap();
        let store = PictureStore::open_with(&dir.path().join("pictures"), NetworkAccess::Any).unwrap();
        let (url, hits) = serve(PNG);
        let files = || std::fs::read_dir(dir.path().join("pictures")).unwrap().count();
        assert_eq!(store.get_unwritten(&url).await.unwrap().bytes, PNG);
        // Asked for again, by either way: the copy in memory answers.
        assert_eq!(store.get_unwritten(&url).await.unwrap().bytes, PNG);
        assert_eq!(store.get(&url).await.unwrap().bytes, PNG);
        assert_eq!((hits.load(Ordering::SeqCst), files()), (1, 0));
        store.forget();
        assert!(store.stored(&url).is_none());
        assert!(store.get_unwritten(&url).await.is_err());
        assert_eq!((hits.load(Ordering::SeqCst), files()), (1, 0));
    }

    #[tokio::test]
    async fn clearing_folder_pictures_keeps_the_store_usable() {
        let dir = tempfile::tempdir().unwrap();
        let store = PictureStore::open_with(dir.path(), NetworkAccess::Any).unwrap();
        let (url, _) = serve(PNG);
        store.get_unwritten(&url).await.unwrap();
        store.clear_memory();
        assert!(store.stored(&url).is_none());
        let (url, _) = serve(PNG);
        store.get(&url).await.unwrap();
        store.discard(&url).unwrap();
        assert!(store.stored(&url).is_none());
    }

    #[tokio::test]
    async fn an_answer_that_comes_after_the_vault_closed_is_not_kept() {
        for unwritten in [true, false] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/late", listener.local_addr().unwrap());
            let (asked, was_asked) = std::sync::mpsc::channel();
            let (answer, may_answer) = std::sync::mpsc::channel::<()>();
            std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let _ = stream.read(&mut [0; 2048]);
                asked.send(()).unwrap();
                may_answer.recv().unwrap();
                let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", PNG.len());
                let _ = stream.write_all(PNG);
            });
            let dir = tempfile::tempdir().unwrap();
            let store = Arc::new(PictureStore::open_with(dir.path(), NetworkAccess::Any).unwrap());
            let (worker, address) = (Arc::clone(&store), url.clone());
            let task = tokio::spawn(async move {
                if unwritten { worker.get_unwritten(&address).await } else { worker.get(&address).await }
            });
            tokio::task::spawn_blocking(move || was_asked.recv().unwrap()).await.unwrap();
            store.forget();
            answer.send(()).unwrap();
            assert!(task.await.unwrap().is_err());
            assert!(store.memory.lock().unwrap().is_empty());
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        }
    }

    #[test]
    fn the_type_comes_from_the_bytes() {
        assert_eq!(picture_type(b"RIFF\x20\0\0\0WEBPVP8 "), Some("image/webp"));
        for avif in [&b"\0\0\0\x1cftypavif\0\0\0\0mif1miaf"[..], b"\0\0\0\x18ftypavis\0\0\0\0msf1", b"\0\0\0\x18ftypmif1\0\0\0\0miafavif"] {
            assert_eq!(picture_type(avif), Some("image/avif"));
        }
        for other in [&b"\0\0\0\x18ftypisom\0\0\0\0mp41avc1"[..], b"\0\0\0\x10ftypmif1\0\0\0\0avif", b"\xff\xff\xff\xffftyp", b"<svg xmlns=\"\">", b""] {
            assert_eq!(picture_type(other), None);
        }
    }

    #[tokio::test]
    async fn an_address_with_unusual_characters_is_asked_for_as_written_and_followed() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let host = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            ["HTTP/1.1 302 Found\r\nlocation: /v2/format:webp/1*a_B-c\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                "HTTP/1.1 200 OK\r\ncontent-type: application/octet-stream\r\ncontent-length: 16\r\nconnection: close\r\n\r\nRIFF\x08\0\0\0WEBPVP8 "]
                .map(|answer| {
                    let (mut stream, _) = listener.accept().unwrap();
                    let mut request = [0; 2048];
                    let size = stream.read(&mut request).unwrap();
                    stream.write_all(answer.as_bytes()).unwrap();
                    String::from_utf8_lossy(&request[..size]).lines().next().unwrap().to_owned()
                })
        });
        let dir = tempfile::tempdir().unwrap();
        let store = PictureStore::open_with(dir.path(), NetworkAccess::Any).unwrap();
        let url = format!("{host}/v2/resize:fit:875/1*a_B-c.jpeg?q=80&n=%20x");
        assert_eq!(store.get(&url).await.unwrap().mime, "image/webp");
        assert_eq!(store.stored(&url).unwrap().mime, "image/webp");
        assert_eq!(server.join().unwrap(),
            ["GET /v2/resize:fit:875/1*a_B-c.jpeg?q=80&n=%20x HTTP/1.1", "GET /v2/format:webp/1*a_B-c HTTP/1.1"]);
    }

    #[tokio::test]
    async fn svg_badges_are_cached_as_pixels_only() {
        let dir = tempfile::tempdir().unwrap();
        let store = PictureStore::open_with(dir.path(), NetworkAccess::Any).unwrap();
        let (url, _) = serve(br#"<svg xmlns="http://www.w3.org/2000/svg" width="91" height="20">
            <script>alert(1)</script><rect width="91" height="20" fill="green"/></svg>"#);
        let badge = store.get(&url).await.unwrap();
        assert_eq!(badge.mime, "image/png");
        assert_eq!(store.stored(&url).unwrap().bytes, badge.bytes);
        let pixels = resvg::tiny_skia::Pixmap::decode_png(&badge.bytes).unwrap();
        assert_eq!((pixels.width(), pixels.height()), (91, 20));
        assert_eq!(pixels.pixel(0, 0).unwrap().green(), 128);
        let huge = br#"<svg xmlns="http://www.w3.org/2000/svg" width="9000" height="9000"><rect width="1" height="1"/></svg>"#;
        assert!(Picture::for_display(huge.to_vec()).is_none());
    }

    #[tokio::test]
    async fn anything_that_is_not_a_picture_is_refused_and_not_asked_for_again() {
        let dir = tempfile::tempdir().unwrap();
        let store = PictureStore::open_with(dir.path(), NetworkAccess::Any).unwrap();
        let (url, hits) = serve(b"<svg onload=alert(1)>");
        assert!(store.get(&url).await.is_err());
        assert!(store.get(&url).await.is_err());
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let guarded = PictureStore::open(dir.path()).unwrap();
        let (local, hits) = serve(PNG);
        assert!(guarded.get(&local).await.is_err());
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }
}
