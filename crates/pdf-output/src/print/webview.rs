//! The WebView2 half of [`super::print`].

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    CallDevToolsProtocolMethodCompletedHandler, CoreWebView2EnvironmentOptions,
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    DownloadStartingEventHandler, NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, PermissionRequestedEventHandler, ProcessFailedEventHandler, WebResourceRequestedEventHandler,
};
use windows::core::{Interface, BOOL, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_TIMEOUT};
use windows::Win32::System::Threading::{
    OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, IStream, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MsgWaitForMultipleObjects, PeekMessageW, TranslateMessage, HWND_MESSAGE, MSG,
    PM_REMOVE, QS_ALLINPUT,
};

use super::{PrintError, PrintJob};

/// `.invalid` can never be a real host. Nothing is looked up: the request
/// handler answers for it.
const ORIGIN: &str = "https://document.invalid/";
const PICTURES: &str = "https://document.invalid/pictures/";
/// Second line of defence behind the request handler: names do not resolve and
/// background services stay quiet.
const BROWSER_ARGUMENTS: &str = "--host-resolver-rules=\"MAP * ~NOTFOUND\" \
    --proxy-server=\"127.0.0.1:9\" --disable-background-networking --disable-sync \
    --disable-component-update --disable-extensions --no-first-run --disable-features=msSmartScreenProtection";
#[test]
fn review_print_allows_inline_pictures() {
    assert!(CSP.split(';').any(|rule| rule.trim().starts_with("img-src ") && rule.split_whitespace().any(|s| s == "data:")));
}

const CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; img-src https://document.invalid data:; \
    base-uri 'none'; form-action 'none'; frame-src 'none'";

fn failed(error: impl std::fmt::Display) -> PrintError {
    PrintError::Failed(error.to_string())
}

/// Print on a thread of its own: WebView2 needs a single-threaded apartment
/// with a message pump, and the caller's thread may be neither.
pub fn print(job: PrintJob<'_>) -> Result<(), PrintError> {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("pdf-print".into())
            .spawn_scoped(scope, || {
                // Balanced by CoUninitialize below, after every COM object is gone.
                unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok().map_err(failed)?;
                let result = print_here(&job);
                unsafe { CoUninitialize() };
                result
            })
            .map_err(failed)?
            .join()
            .unwrap_or_else(|_| Err(PrintError::Failed("the print thread stopped".into())))
    })
}

/// Runs the message pump until `answer` has a value, or time or the user ends it.
#[derive(Clone, Copy)]
struct Pump<'a> {
    cancel: &'a AtomicBool,
    crashed: &'a AtomicBool,
    deadline: Instant,
}

impl Pump<'_> {
    fn wait<T>(&self, answer: &Receiver<T>) -> Result<T, PrintError> {
        loop {
            match answer.try_recv() {
                Ok(value) => return Ok(value),
                Err(TryRecvError::Disconnected) => return Err(failed("the print engine stopped")),
                Err(TryRecvError::Empty) => {}
            }
            if self.cancel.load(Ordering::Relaxed) {
                return Err(PrintError::Cancelled);
            }
            if self.crashed.load(Ordering::Relaxed) {
                return Err(failed("the print engine stopped"));
            }
            if Instant::now() >= self.deadline {
                return Err(PrintError::TimedOut);
            }
            self.turn(50);
        }
    }

    fn turn(&self, wait_ms: u32) {
        unsafe {
            MsgWaitForMultipleObjects(None, false, wait_ms, QS_ALLINPUT);
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
}

/// Closes the hidden browser however printing ends, and waits until its process
/// is gone: it holds files in its profile, which the caller wants to delete.
struct Browser<'a> {
    controller: ICoreWebView2Controller,
    /// Opened right after the start, so the number can't belong to another
    /// process by the time it is used. The profile is this job's own, so no
    /// other window shares this browser.
    process: Option<HANDLE>,
    pump: Pump<'a>,
}

impl<'a> Browser<'a> {
    fn new(controller: ICoreWebView2Controller, pump: Pump<'a>) -> Self {
        let mut id = 0;
        let process = unsafe {
            controller
                .CoreWebView2()
                .and_then(|view| view.BrowserProcessId(&mut id))
                .and_then(|()| OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, false, id))
        }
        .ok();
        Self { controller, process, pump }
    }
}

impl Drop for Browser<'_> {
    fn drop(&mut self) {
        let _ = unsafe { self.controller.Close() };
        let Some(process) = self.process else { return };
        let patience = Instant::now() + Duration::from_secs(5);
        while unsafe { WaitForSingleObject(process, 0) } == WAIT_TIMEOUT {
            if Instant::now() >= patience {
                // Still busy with a long document nobody waits for.
                unsafe {
                    let _ = TerminateProcess(process, 1);
                    WaitForSingleObject(process, 2000);
                }
                break;
            }
            self.pump.turn(50);
        }
        let _ = unsafe { CloseHandle(process) };
    }
}

fn print_here(job: &PrintJob<'_>) -> Result<(), PrintError> {
    let pump = Pump { cancel: job.cancel, crashed: &AtomicBool::new(false), deadline: Instant::now() + job.timeout };
    let environment = environment(&pump, job.profile)?;
    print_with(&pump, &environment, job)
}

fn print_with(pump: &Pump<'_>, environment: &ICoreWebView2Environment, job: &PrintJob<'_>) -> Result<(), PrintError> {
    let (send, created) = channel();
    unsafe {
        environment.CreateCoreWebView2Controller(
            HWND_MESSAGE,
            &CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |result, controller| {
                let _ = send.send(result.map(|()| controller));
                Ok(())
            })),
        )
    }
    .map_err(|e| PrintError::Unavailable(e.to_string()))?;
    let controller = match pump.wait(&created) {
        Ok(controller) => controller,
        Err(stopped) => {
            // The browser is on its way. Let it arrive, so it can be closed.
            let patience = Instant::now() + Duration::from_secs(15);
            while Instant::now() < patience {
                match created.try_recv() {
                    Err(TryRecvError::Empty) => pump.turn(50),
                    Ok(Ok(Some(controller))) => {
                        drop(Browser::new(controller, *pump));
                        break;
                    }
                    _ => break,
                }
            }
            return Err(stopped);
        }
    };
    let controller = controller
        .map_err(|e| PrintError::Unavailable(e.to_string()))?
        .ok_or_else(|| PrintError::Unavailable("no browser was created".into()))?;
    let browser = Browser::new(controller, *pump);
    let view = unsafe { browser.controller.CoreWebView2() }.map_err(failed)?;
    lock_down(environment, &view, job).map_err(failed)?;

    // A crashed page would otherwise look like a very slow one.
    let mut token = 0;
    let crashed = std::sync::Arc::new(AtomicBool::new(false));
    let flag = crashed.clone();
    unsafe {
        view.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |_, _| {
                flag.store(true, Ordering::Relaxed);
                Ok(())
            })),
            &mut token,
        )
    }
    .map_err(failed)?;
    let pump = &Pump { crashed: &crashed, ..*pump };

    let (send, loaded) = channel();
    unsafe {
        view.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new(move |_, args| {
                let mut ok = BOOL(0);
                if let Some(args) = args {
                    args.IsSuccess(&mut ok)?;
                }
                let _ = send.send(ok.as_bool());
                Ok(())
            })),
            &mut token,
        )
        .map_err(failed)?;
        view.Navigate(&HSTRING::from(ORIGIN)).map_err(failed)?;
    }
    if !pump.wait(&loaded)? {
        return Err(failed("the document did not load"));
    }
    write_pdf(pump, &view, job.output)
}

fn environment(pump: &Pump<'_>, profile: &Path) -> Result<ICoreWebView2Environment, PrintError> {
    let options = CoreWebView2EnvironmentOptions::default();
    unsafe { options.set_additional_browser_arguments(BROWSER_ARGUMENTS.into()) };
    let options: ICoreWebView2EnvironmentOptions = options.into();
    let (send, created) = channel();
    unsafe {
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            &HSTRING::from(profile),
            &options,
            &CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |result, environment| {
                let _ = send.send(result.map(|()| environment));
                Ok(())
            })),
        )
    }
    .map_err(|e| PrintError::Unavailable(e.to_string()))?;
    pump.wait(&created)?
        .map_err(|e| PrintError::Unavailable(e.to_string()))?
        .ok_or_else(|| PrintError::Unavailable("no browser engine was found".into()))
}

fn take_string(read: impl FnOnce(*mut PWSTR) -> windows::core::Result<()>) -> windows::core::Result<String> {
    let mut text = PWSTR::null();
    read(&mut text)?;
    if text.is_null() {
        return Ok(String::new());
    }
    // The engine hands over a string it allocated; it is ours to free.
    unsafe {
        let copy = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.0 as *const _));
        Ok(copy)
    }
}

/// Everything the page may not do, switched off before it loads.
fn lock_down(
    environment: &ICoreWebView2Environment,
    view: &ICoreWebView2,
    job: &PrintJob<'_>,
) -> windows::core::Result<()> {
    let mut token = 0;
    unsafe {
        let settings = view.Settings()?;
        settings.SetIsScriptEnabled(false)?;
        settings.SetIsWebMessageEnabled(false)?;
        settings.SetAreHostObjectsAllowed(false)?;
        settings.SetAreDefaultScriptDialogsEnabled(false)?;
        settings.SetAreDefaultContextMenusEnabled(false)?;
        settings.SetAreDevToolsEnabled(false)?;
        settings.SetIsStatusBarEnabled(false)?;
        settings.SetIsBuiltInErrorPageEnabled(false)?;

        // Only the document itself may ever be opened.
        view.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    if take_string(|text| args.Uri(text))? != ORIGIN {
                        args.SetCancel(true)?;
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
        view.add_FrameNavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(|_, args| match args {
                Some(args) => args.SetCancel(true),
                None => Ok(()),
            })),
            &mut token,
        )?;
        view.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(|_, args| match args {
                Some(args) => args.SetHandled(true),
                None => Ok(()),
            })),
            &mut token,
        )?;
        view.add_PermissionRequested(
            &PermissionRequestedEventHandler::create(Box::new(|_, args| match args {
                Some(args) => args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY),
                None => Ok(()),
            })),
            &mut token,
        )?;
        if let Ok(view) = view.cast::<ICoreWebView2_4>() {
            view.add_DownloadStarting(
                &DownloadStartingEventHandler::create(Box::new(|_, args| match args {
                    Some(args) => args.SetCancel(true),
                    None => Ok(()),
                })),
                &mut token,
            )?;
        }

        view.AddWebResourceRequestedFilter(&HSTRING::from("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)?;
        let environment = environment.clone();
        let html = job.html.clone();
        let pictures = job.pictures.to_path_buf();
        view.add_WebResourceRequested(
            &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let request = args.Request()?;
                let uri = take_string(|text| request.Uri(text))?;
                let (body, status, headers) = answer(&uri, &html, &pictures);
                let response = environment.CreateWebResourceResponse(
                    body.as_ref(),
                    status,
                    &HSTRING::from(if status == 200 { "OK" } else { "Forbidden" }),
                    &HSTRING::from(headers),
                )?;
                args.SetResponse(&response)
            })),
            &mut token,
        )?;
    }
    Ok(())
}

/// The whole "server" of the document: one page and its pictures.
fn answer(uri: &str, html: &str, pictures: &Path) -> (Option<IStream>, i32, String) {
    let stream = |bytes: &[u8]| unsafe { SHCreateMemStream(Some(bytes)) };
    if uri == ORIGIN {
        let headers = format!("Content-Type: text/html; charset=utf-8\r\nContent-Security-Policy: {CSP}");
        return (stream(html.as_bytes()), 200, headers);
    }
    let picture: Option<PathBuf> = uri
        .strip_prefix(PICTURES)
        .and_then(|number| number.parse::<u32>().ok())
        .map(|number| pictures.join(number.to_string()));
    if let Some(bytes) = picture.and_then(|path| std::fs::read(path).ok()) {
        // The bytes were checked by the hub; the engine tells the format apart.
        return (stream(&bytes), 200, "X-Content-Type-Options: nosniff\r\nContent-Type: image/*".into());
    }
    (None, 403, String::new())
}

fn call(pump: &Pump<'_>, view: &ICoreWebView2, method: &str, arguments: &str) -> Result<String, PrintError> {
    let (send, done) = channel();
    unsafe {
        view.CallDevToolsProtocolMethod(
            &HSTRING::from(method),
            &HSTRING::from(arguments),
            &CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |result, json| {
                let _ = send.send(result.map(|()| json));
                Ok(())
            })),
        )
    }
    .map_err(failed)?;
    pump.wait(&done)?.map_err(failed)
}

/// `Page.printToPDF` is the same engine as `PrintToPdf`, but it also follows the
/// document's own `@page` size and writes an outline and reading order.
/// The engine keeps the PDF and hands it over in pieces.
fn write_pdf(pump: &Pump<'_>, view: &ICoreWebView2, output: &Path) -> Result<(), PrintError> {
    let printed = call(
        pump,
        view,
        "Page.printToPDF",
        r#"{"printBackground":true,"preferCSSPageSize":true,"generateDocumentOutline":true,"generateTaggedPDF":true,"transferMode":"ReturnAsStream"}"#,
    )?;
    let stream = text_field(&printed, "stream").ok_or_else(|| failed("no PDF was returned"))?;
    // The handle goes back into JSON, so only a plain one is accepted.
    if stream.is_empty() || !stream.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(failed("no PDF was returned"));
    }
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(output).map_err(failed)?;
    loop {
        let piece = call(pump, view, "IO.read", &format!(r#"{{"handle":"{stream}","size":1048576}}"#))?;
        let data = text_field(&piece, "data").ok_or_else(|| failed("the PDF was cut short"))?;
        if piece.contains(r#""base64Encoded":true"#) {
            file.write_all(&decode_base64(data).ok_or_else(|| failed("the PDF was cut short"))?).map_err(failed)?;
        } else {
            file.write_all(data.as_bytes()).map_err(failed)?;
        }
        if piece.contains(r#""eof":true"#) {
            break;
        }
    }
    file.sync_all().map_err(failed)
}

/// One string value of a flat DevTools answer. The values read here (a stream
/// number and base64 text) never contain escapes.
fn text_field<'a>(json: &'a str, name: &str) -> Option<&'a str> {
    let start = json.find(&format!("\"{name}\":\""))? + name.len() + 4;
    json[start..].split('"').next()
}

fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut bits, mut held) = (0u32, 0);
    for byte in text.bytes().take_while(|b| *b != b'=') {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = bits << 6 | u32::from(value);
        held += 6;
        if held >= 8 {
            held -= 8;
            out.push((bits >> held) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_and_fields_are_read() {
        assert_eq!(decode_base64("JVBERi0xLjQK").unwrap(), b"%PDF-1.4\n");
        assert_eq!(decode_base64("YQ==").unwrap(), b"a");
        assert!(decode_base64("a b").is_none());
        assert_eq!(text_field(r#"{"data":"","stream":"1"}"#, "stream"), Some("1"));
    }
}
