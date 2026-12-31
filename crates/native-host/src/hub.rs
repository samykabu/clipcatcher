//! One framed request and reply per connection to the desktop hub.

#[cfg(unix)]
#[path = "socket.rs"]
mod socket;

#[cfg(any(windows, test))]
pub const HUB_PIPE_NAME: &str = r"\\.\pipe\clipperfeed-hub";

#[derive(Debug, PartialEq, Eq)]
pub enum HubError {
    Unavailable,
    PipeFailure,
    Timeout,
}

pub fn forward_to_hub(request: &[u8]) -> Result<Vec<u8>, HubError> {
    #[cfg(windows)]
    {
        windows::exchange(&pipe_name(std::env::var_os("CLIPPERFEED_PROFILE_DIR")), request)
    }
    #[cfg(unix)]
    {
        use crate::framing;
        use std::os::unix::net::UnixStream;
        let mut stream = socket::path().and_then(UnixStream::connect)
            .map_err(|_| HubError::Unavailable)?;
        let timeout = Some(std::time::Duration::from_secs(5));
        stream.set_read_timeout(timeout).map_err(|_| HubError::PipeFailure)?;
        stream.set_write_timeout(timeout).map_err(|_| HubError::PipeFailure)?;
        framing::write_message_with_limit(&mut stream, request, framing::DEFAULT_MAX_MESSAGE_BYTES)
            .map_err(|_| HubError::PipeFailure)?;
        framing::read_message_with_limit(&mut stream, framing::MAX_OUTBOUND_MESSAGE_BYTES)
            .map_err(|err| match err {
                framing::FrameError::Io(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => HubError::Timeout,
                _ => HubError::PipeFailure,
            })
    }
}

/// The app's pipe, or the one of the separate copy that
/// `CLIPPERFEED_PROFILE_DIR` names (see `paths::profile` in the core crate).
/// An unusable value gives a pipe nobody serves, never the user's own app.
#[cfg(windows)]
fn pipe_name(profile: Option<std::ffi::OsString>) -> String {
    match profile {
        None => HUB_PIPE_NAME.into(),
        Some(dir) => {
            let name = std::path::Path::new(&dir).file_name().unwrap_or_default();
            format!("{HUB_PIPE_NAME}-{}", name.to_string_lossy())
        }
    }
}

#[cfg(windows)]
mod windows {
    use super::HubError;
    use crate::framing::{self, FrameError, DEFAULT_MAX_MESSAGE_BYTES, MAX_OUTBOUND_MESSAGE_BYTES};
    use std::ffi::c_void;
    use std::fs::{File, OpenOptions};
    use std::io::{self, Read, Write};
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
    use std::ptr::{null, null_mut};
    use std::time::{Duration, Instant};

    const HUB_TIMEOUT: Duration = Duration::from_millis(5_000);
    const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
    const SECURITY_IDENTIFICATION: u32 = 0x0001_0000;
    const BUSY_RETRY: Duration = Duration::from_millis(10);
    const ERROR_PIPE_BUSY: i32 = 231;
    const ERROR_IO_INCOMPLETE: i32 = 996;
    const ERROR_IO_PENDING: i32 = 997;
    const WAIT_TIMEOUT: i32 = 258;

    pub(super) fn exchange(name: &str, request: &[u8]) -> Result<Vec<u8>, HubError> {
        let deadline = Instant::now() + HUB_TIMEOUT;
        let file = open(name, deadline)?;
        // SAFETY: a successful CreateEventW returns a new handle owned by this call.
        let event = unsafe {
            let handle = CreateEventW(null(), 1, 0, null());
            if handle.is_null() {
                return Err(HubError::PipeFailure);
            }
            OwnedHandle::from_raw_handle(handle)
        };
        let mut pipe = Pipe {
            file,
            event,
            deadline,
        };
        framing::write_message_with_limit(&mut pipe, request, DEFAULT_MAX_MESSAGE_BYTES)
            .map_err(pipe_error)?;
        framing::read_message_with_limit(&mut pipe, MAX_OUTBOUND_MESSAGE_BYTES).map_err(|err| {
            match err {
                FrameError::Io(err) => pipe_error(err),
                _ => HubError::PipeFailure,
            }
        })
    }

    /// The hub answers one host at a time and Chrome starts a host for every
    /// message, so a busy pipe means "wait", not "the app isn't running".
    fn open(name: &str, deadline: Instant) -> Result<File, HubError> {
        loop {
            let opened = OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(FILE_FLAG_OVERLAPPED)
                // The pipe server may identify the host's user but cannot impersonate it.
                .security_qos_flags(SECURITY_IDENTIFICATION)
                .open(name);
            match opened {
                Ok(file) => return Ok(file),
                Err(err) if err.raw_os_error() != Some(ERROR_PIPE_BUSY) => {
                    return Err(HubError::Unavailable)
                }
                Err(_) if Instant::now() >= deadline => return Err(HubError::Timeout),
                Err(_) => std::thread::sleep(BUSY_RETRY),
            }
        }
    }

    fn pipe_error(err: io::Error) -> HubError {
        if err.kind() == io::ErrorKind::TimedOut {
            HubError::Timeout
        } else {
            HubError::PipeFailure
        }
    }

    struct Pipe {
        file: File,
        event: OwnedHandle,
        deadline: Instant,
    }

    impl Pipe {
        fn transfer(
            &mut self,
            start: impl FnOnce(RawHandle, *mut Overlapped) -> i32,
        ) -> io::Result<usize> {
            if Instant::now() >= self.deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let mut operation = Overlapped {
                internal: 0,
                internal_high: 0,
                offset: [0; 2],
                event: self.event.as_raw_handle(),
            };
            let operation = &raw mut operation;
            let file = self.file.as_raw_handle();
            let mut count = 0;
            // SAFETY: the file, event, OVERLAPPED and caller's buffer remain live
            // until completion, including when the deadline requires cancellation.
            unsafe {
                if start(file, operation) == 0 {
                    let err = io::Error::last_os_error();
                    if err.raw_os_error() != Some(ERROR_IO_PENDING) {
                        return Err(err);
                    }
                }
                let remaining = self.deadline.saturating_duration_since(Instant::now());
                let millis = remaining.as_nanos().div_ceil(1_000_000) as u32;
                if GetOverlappedResultEx(file, operation, &mut count, millis, 0) != 0 {
                    return Ok(count as usize);
                }
                let err = io::Error::last_os_error();
                if err
                    .raw_os_error()
                    .is_some_and(|code| matches!(code, WAIT_TIMEOUT | ERROR_IO_INCOMPLETE))
                {
                    CancelIoEx(file, operation);
                    GetOverlappedResult(file, operation, &mut count, 1);
                    return Err(io::ErrorKind::TimedOut.into());
                }
                Err(err)
            }
        }
    }

    impl Read for Pipe {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.transfer(|file, operation| {
                // SAFETY: the writable slice lives through transfer's completion wait.
                unsafe {
                    ReadFile(
                        file,
                        buf.as_mut_ptr(),
                        buf.len() as u32,
                        null_mut(),
                        operation,
                    )
                }
            })
        }
    }

    impl Write for Pipe {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.transfer(|file, operation| {
                // SAFETY: the source slice lives through transfer's completion wait.
                unsafe { WriteFile(file, buf.as_ptr(), buf.len() as u32, null_mut(), operation) }
            })
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: [u32; 2],
        event: RawHandle,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateEventW(
            attributes: *const c_void,
            manual_reset: i32,
            initial_state: i32,
            name: *const u16,
        ) -> RawHandle;
        fn ReadFile(
            file: RawHandle,
            buffer: *mut u8,
            length: u32,
            count: *mut u32,
            operation: *mut Overlapped,
        ) -> i32;
        fn WriteFile(
            file: RawHandle,
            buffer: *const u8,
            length: u32,
            count: *mut u32,
            operation: *mut Overlapped,
        ) -> i32;
        fn GetOverlappedResultEx(
            file: RawHandle,
            operation: *mut Overlapped,
            count: *mut u32,
            millis: u32,
            alertable: i32,
        ) -> i32;
        fn CancelIoEx(file: RawHandle, operation: *mut Overlapped) -> i32;
        fn GetOverlappedResult(
            file: RawHandle,
            operation: *mut Overlapped,
            count: *mut u32,
            wait: i32,
        ) -> i32;
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use serde_json::{json, Value};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::{sync::mpsc, thread};

        const PIPE_ACCESS_DUPLEX: u32 = 3;
        const PIPE_TYPE_MESSAGE: u32 = 4;
        const PIPE_READMODE_MESSAGE: u32 = 2;
        const PIPE_REJECT_REMOTE_CLIENTS: u32 = 8;
        const ERROR_PIPE_CONNECTED: i32 = 535;

        extern "system" {
            fn CreateNamedPipeW(
                name: *const u16,
                open_mode: u32,
                pipe_mode: u32,
                max_instances: u32,
                out_buffer_size: u32,
                in_buffer_size: u32,
                default_timeout: u32,
                attributes: *const c_void,
            ) -> RawHandle;
            fn ConnectNamedPipe(file: RawHandle, operation: *mut Overlapped) -> i32;
            fn FlushFileBuffers(file: RawHandle) -> i32;
        }

        fn pipe_name() -> String {
            static NEXT_PIPE: AtomicUsize = AtomicUsize::new(0);
            format!(
                "{}-test-{}-{}",
                crate::hub::HUB_PIPE_NAME,
                std::process::id(),
                NEXT_PIPE.fetch_add(1, Ordering::Relaxed)
            )
        }

        fn mock_pipe(
            name: &str,
            serve: impl FnOnce(&mut File) + Send + 'static,
        ) -> thread::JoinHandle<()> {
            let wide: Vec<_> = name.encode_utf16().chain([0]).collect();
            // SAFETY: the name is NUL-terminated and the File owns the new handle.
            let mut server = unsafe {
                let handle = CreateNamedPipeW(
                    wide.as_ptr(),
                    PIPE_ACCESS_DUPLEX,
                    PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    4096,
                    4096,
                    0,
                    null(),
                );
                assert_ne!(handle as isize, -1, "{}", io::Error::last_os_error());
                File::from_raw_handle(handle)
            };
            thread::spawn(move || {
                // SAFETY: the server handle is live and opened for synchronous I/O.
                if unsafe { ConnectNamedPipe(server.as_raw_handle(), null_mut()) } == 0 {
                    let err = io::Error::last_os_error();
                    assert_eq!(err.raw_os_error(), Some(ERROR_PIPE_CONNECTED), "{err}");
                }
                serve(&mut server);
            })
        }

        fn round_trip(name: &str, request: &[u8]) -> Vec<u8> {
            let mut input = Vec::new();
            framing::write_message_with_limit(&mut input, request, DEFAULT_MAX_MESSAGE_BYTES)
                .unwrap();
            let mut output = Vec::new();
            assert_eq!(
                crate::run(&mut input.as_slice(), &mut output, |bytes| exchange(name, bytes), || false),
                "stdin closed"
            );
            framing::read_message(&mut output.as_slice()).unwrap()
        }

        fn envelope(kind: &str, payload: Value) -> Vec<u8> {
            serde_json::to_vec_pretty(&json!({
                "protocolVersion": 1, "type": kind, "payload": payload
            }))
            .unwrap()
        }

        fn round_trip_with_reply(request: &[u8], reply: &[u8]) -> Vec<u8> {
            let name = pipe_name();
            let expected_request = request.to_vec();
            let mut frame = Vec::new();
            framing::write_message(&mut frame, reply).unwrap();
            let server = mock_pipe(&name, move |pipe| {
                assert_eq!(framing::read_message(pipe).unwrap(), expected_request);
                // Reply in one pipe message to exercise byte-mode reads on the client.
                pipe.write_all(&frame).unwrap();
                // SAFETY: this waits for the reader before closing the live server handle.
                assert_ne!(unsafe { FlushFileBuffers(pipe.as_raw_handle()) }, 0);
            });
            let relayed = round_trip(&name, request);
            server.join().unwrap();
            relayed
        }

        #[test]
        fn a_busy_hub_is_waited_for_and_not_called_absent() {
            let name = pipe_name();
            let (free, wait) = mpsc::channel::<()>();
            let server = mock_pipe(&name, move |_| wait.recv().unwrap());
            let first = OpenOptions::new().read(true).write(true).open(&name).unwrap();

            let soon = Instant::now() + Duration::from_millis(50);
            assert_eq!(open(&name, soon).unwrap_err(), HubError::Timeout);

            // Still waiting as long as the first host has its turn.
            let waiting = thread::spawn({
                let name = name.clone();
                move || open(&name, Instant::now() + HUB_TIMEOUT).map(|_| ())
            });
            thread::sleep(Duration::from_millis(50));
            assert!(!waiting.is_finished());
            free.send(()).unwrap();
            server.join().unwrap();
            drop(first);
            // Without any server the pipe is gone, which does mean "not running".
            assert_eq!(waiting.join().unwrap(), Err(HubError::Unavailable));
        }

        #[test]
        fn forwards_and_relays_hub_envelopes_byte_for_byte() {
            let cases = [
                (
                    envelope(
                        "clip.save",
                        json!({
                            "requestId": "clip", "mode": "article", "title": "Example",
                            "url": "https://example.test", "capturedAt": "2026-12-11T14:30:00+03:00",
                            "markdown": "x".repeat(MAX_OUTBOUND_MESSAGE_BYTES)
                        }),
                    ),
                    envelope(
                        "clip.result",
                        json!({
                            "requestId": "clip", "ok": true, "filePath": "clips/Example.md", "itemId": "i1"
                        }),
                    ),
                ),
                (
                    envelope(
                        "status",
                        json!({"requestId": "status", "client": "extension"}),
                    ),
                    envelope(
                        "hub.status",
                        json!({
                            "requestId": "status", "connected": true, "version": "0.1.0", "vaultPath": r"C:\Notes"
                        }),
                    ),
                ),
                (
                    envelope("listDestinations", json!({"requestId": "dest"})),
                    envelope(
                        "listDestinations.result",
                        json!({"requestId": "dest", "destinations": ["AI"]}),
                    ),
                ),
                (
                    envelope(
                        "feed.subscribe",
                        json!({"requestId": "feed", "feedUrl": "https://example.test/rss"}),
                    ),
                    envelope(
                        "feed.result",
                        json!({
                            "type": "feed.result", "requestId": "feed", "ok": true,
                            "subscriptionId": "s1", "alreadySubscribed": false
                        }),
                    ),
                ),
                (
                    envelope(
                        "feed.subscribe",
                        json!({"requestId": "feed", "feedUrl": "https://example.test/rss"}),
                    ),
                    envelope(
                        "error",
                        json!({
                            "requestId": "feed", "error": {"code": "feed_invalid", "message": "Invalid feed"}
                        }),
                    ),
                ),
                (
                    envelope(
                        "operationStatus",
                        json!({"requestId": "query", "opId": "clip"}),
                    ),
                    envelope(
                        "operationStatus.result",
                        json!({
                            "requestId": "query", "opId": "clip", "state": "done",
                            "result": {
                                "type": "clip.result", "requestId": "clip", "ok": true,
                                "filePath": "clips/Example.md", "itemId": "i1"
                            }
                        }),
                    ),
                ),
            ];
            assert!(cases[0].0.len() > MAX_OUTBOUND_MESSAGE_BYTES);
            for (request, reply) in cases {
                assert_eq!(round_trip_with_reply(&request, &reply), reply);
            }
        }

        #[test]
        fn invalid_hub_payloads_become_bounded_correlated_errors() {
            // Exercise byte-for-byte forwarding for a v0.1.0 extension.
            let status = envelope("status", json!({"requestId": "request", "client":"extension"}));
            let cases = [
                (
                    envelope(
                        "clip.save",
                        json!({
                            "requestId": "request", "mode": "page", "title": "Example",
                            "url": "https://example.test", "capturedAt": "2026-12-11T14:30:00+03:00",
                            "markdown": "Example"
                        }),
                    ),
                    "clip.result",
                    json!({"requestId": "request", "ok": true}),
                ),
                (
                    envelope(
                        "feed.subscribe",
                        json!({"requestId": "request", "feedUrl": "https://example.test/rss"}),
                    ),
                    "feed.result",
                    json!({
                        "requestId": "request", "ok": true,
                        "subscriptionId": "s1", "alreadySubscribed": "false"
                    }),
                ),
                (
                    status.clone(),
                    "hub.status",
                    json!({"requestId": "request", "connected": false, "vaultPath": "private"}),
                ),
                (
                    envelope("listDestinations", json!({"requestId": "request"})),
                    "listDestinations.result",
                    json!({"requestId": "request", "destinations": ["../private"]}),
                ),
                (
                    envelope("operationStatus", json!({"requestId": "request", "opId": "clip"})),
                    "operationStatus.result",
                    json!({
                        "requestId": "request", "opId": "clip", "state": "done",
                        "result": {"type": "clip.result", "requestId": "clip", "ok": false}
                    }),
                ),
                (
                    status,
                    "error",
                    json!({
                        "requestId": "request",
                        "error": {"code": "internal", "message": "private".repeat(200)}
                    }),
                ),
            ];
            for (request, kind, payload) in cases {
                let reply = round_trip_with_reply(&request, &envelope(kind, payload));
                assert!(reply.len() < 1024, "{kind}");
                assert_eq!(
                    serde_json::from_slice::<Value>(&reply).unwrap(),
                    json!({
                        "protocolVersion": 1,
                        "type": "error",
                        "payload": {
                            "requestId": "request",
                            "error": {"code": "internal", "message": "hub returned an invalid reply"}
                        }
                    }),
                    "{kind}"
                );
            }
        }

        #[test]
        fn incomplete_reply_hits_the_five_second_deadline() {
            let name = pipe_name();
            let (client_done, wait_for_client) = mpsc::channel();
            let server = mock_pipe(&name, move |pipe| {
                framing::read_message(pipe).unwrap();
                pipe.write_all(&12u32.to_le_bytes()).unwrap();
                wait_for_client
                    .recv_timeout(HUB_TIMEOUT + Duration::from_secs(3))
                    .unwrap();
            });

            let started = Instant::now();
            let reply = round_trip(
                &name,
                &envelope(
                    "operationStatus",
                    json!({
                        "requestId": "query", "opId": "clip"
                    }),
                ),
            );
            let elapsed = started.elapsed();
            client_done.send(()).unwrap();
            server.join().unwrap();

            assert!(
                elapsed >= HUB_TIMEOUT - Duration::from_millis(100),
                "{elapsed:?}"
            );
            assert!(
                elapsed < HUB_TIMEOUT + Duration::from_secs(2),
                "{elapsed:?}"
            );
            let reply: Value = serde_json::from_slice(&reply).unwrap();
            assert_eq!(reply["type"], "error");
            assert_eq!(reply["payload"]["requestId"], "query");
            assert_eq!(reply["payload"]["error"]["code"], "hub_unavailable");
            assert_eq!(reply["payload"]["error"]["message"], "hub reply timed out");
        }

        #[test]
        fn absent_and_oversized_pipe_replies_stay_correlated() {
            let request = envelope("listDestinations", json!({"requestId": "missing"}));
            let reply: Value = serde_json::from_slice(&round_trip(&pipe_name(), &request)).unwrap();
            assert_eq!(reply["payload"]["requestId"], "missing");
            assert_eq!(reply["payload"]["error"]["code"], "hub_unavailable");
            assert_eq!(reply["payload"]["error"]["message"], "hub is not running");

            let name = pipe_name();
            let server = mock_pipe(&name, move |pipe| {
                framing::read_message(pipe).unwrap();
                pipe.write_all(&(MAX_OUTBOUND_MESSAGE_BYTES as u32 + 1).to_le_bytes())
                    .unwrap();
                // SAFETY: keep the live handle open until the client reads the length.
                assert_ne!(unsafe { FlushFileBuffers(pipe.as_raw_handle()) }, 0);
            });
            let reply: Value = serde_json::from_slice(&round_trip(&name, &request)).unwrap();
            assert_eq!(reply["payload"]["requestId"], "missing");
            assert_eq!(reply["payload"]["error"]["code"], "hub_unavailable");
            assert_eq!(
                reply["payload"]["error"]["message"],
                "hub pipe exchange failed"
            );
            server.join().unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::HUB_PIPE_NAME;

    #[test]
    fn hub_pipe_name_matches_typescript_contract() {
        let source = include_str!("../../../packages/contracts/src/index.ts");
        let literal = source
            .lines()
            .find_map(|line| line.strip_prefix("export const HUB_PIPE_NAME = "))
            .unwrap()
            .trim_end_matches(';');
        assert_eq!(
            serde_json::from_str::<String>(literal).unwrap(),
            HUB_PIPE_NAME
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_profile_never_uses_the_pipe_of_the_users_app() {
        assert_eq!(super::pipe_name(None), HUB_PIPE_NAME);
        for (dir, pipe) in [(r"C:\checks\one", "-one"), ("", "-"), (r"C:\", "-")] {
            assert_eq!(super::pipe_name(Some(dir.into())), format!("{HUB_PIPE_NAME}{pipe}"));
        }
    }
}
