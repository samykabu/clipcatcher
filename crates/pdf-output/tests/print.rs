//! Prints with the real WebView2 of this computer.
#![cfg(windows)]

use std::net::TcpListener;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use clipperfeed_pdf_output::print::{print, remove_folder, PrintError, PrintJob, PRINT_TIMEOUT};
use clipperfeed_pdf_output::save::page_count;

fn run(html: String, folder: &Path, cancel: &AtomicBool, timeout: Duration) -> Result<(), PrintError> {
    let pictures = folder.join("pictures");
    std::fs::create_dir_all(&pictures).unwrap();
    print(PrintJob {
        html,
        pictures: &pictures,
        output: &folder.join("out.pdf"),
        profile: &folder.join("profile"),
        cancel,
        timeout,
    })
}

/// The page is NOT cleaned here: the browser alone must keep it inside.
#[test]
fn a_hostile_page_runs_nothing_and_reaches_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let secret = folder.path().join("secret.html");
    std::fs::write(&secret, "<p>SECRET</p>").unwrap();
    let html = format!(
        "<!doctype html><html><head><meta http-equiv=refresh content='0;url=http://127.0.0.1:{port}/refresh'>\
         <link rel=stylesheet href='http://127.0.0.1:{port}/a.css'><link rel=preconnect href='http://127.0.0.1:{port}'>\
         <style>@import 'http://127.0.0.1:{port}/b.css'; body{{background:url(http://localhost:{port}/c.png)}}</style></head>\
         <body><p>Only page</p><img src='http://127.0.0.1:{port}/d.png'><img src='file:///{}'>\
         <iframe src='http://127.0.0.1:{port}/e'></iframe><iframe src='file:///{}'></iframe>\
         <iframe srcdoc='<script>top.location=\"http://127.0.0.1:{port}/f\"</script>'></iframe>\
         <script>document.body.innerHTML='<h1 style=\"break-before:page\">x</h1>'.repeat(9);fetch('http://127.0.0.1:{port}/g')</script>\
         <img src=x onerror=\"fetch('http://127.0.0.1:{port}/h')\"></body></html>",
        secret.display(), secret.display(),
    );
    run(html, folder.path(), &AtomicBool::new(false), PRINT_TIMEOUT).unwrap();
    assert!(listener.accept().is_err(), "the page reached the network");
    let pdf = std::fs::read(folder.path().join("out.pdf")).unwrap();
    assert_eq!(page_count(&pdf), Some(1), "a script added pages");
    let start = Instant::now();
    assert!(remove_folder(folder.path(), Duration::from_secs(60)), "the browser profile is released");
    println!("profile released after {:?}", start.elapsed());
}

#[test]
fn the_page_size_comes_from_the_document() {
    for (paper, media_box) in [("A4", "594.95996 841.91998"), ("Letter", "612 792")] {
        let folder = tempfile::tempdir().unwrap();
        let html = format!("<!doctype html><style>@page{{size:{paper}}}</style><h1>x</h1>");
        run(html, folder.path(), &AtomicBool::new(false), PRINT_TIMEOUT).unwrap();
        let pdf = std::fs::read(folder.path().join("out.pdf")).unwrap();
        assert!(String::from_utf8_lossy(&pdf).contains(&format!("/MediaBox [0 0 {media_box}]")), "{paper}");
    }
}

#[test]
fn printing_can_be_cancelled_and_timed_out() {
    let long = "<!doctype html>".to_owned() + &"<h1>Title</h1><p>Some text for the page.</p>".repeat(60_000);
    let folder = tempfile::tempdir().unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let user = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1500));
        flag.store(true, Ordering::Relaxed);
    });
    let start = Instant::now();
    assert!(matches!(run(long.clone(), folder.path(), &cancel, PRINT_TIMEOUT), Err(PrintError::Cancelled)));
    assert!(start.elapsed() < Duration::from_secs(30), "{:?}", start.elapsed());
    user.join().unwrap();

    let folder = tempfile::tempdir().unwrap();
    let result = run(long, folder.path(), &AtomicBool::new(false), Duration::from_millis(300));
    assert!(matches!(result, Err(PrintError::TimedOut)));
}
