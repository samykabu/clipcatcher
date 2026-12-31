//! Starts the desktop app for `app.open` when the hub is not running.
//!
//! The program is fixed: `clipperfeed-desktop.exe` in this host's own folder,
//! where the installer puts both. Nothing in a message reaches the command line.

use std::io;
use std::path::{Path, PathBuf};

#[cfg(unix)]
const DESKTOP_EXE: &str = "clipperfeed-desktop";
#[cfg(windows)]
const DESKTOP_EXE: &str = "clipperfeed-desktop.exe";

pub fn start_desktop_app() -> bool {
    let started = std::env::current_exe()
        .and_then(|host| desktop_app(&host))
        .and_then(|app| start(&app));
    if let Err(error) = &started {
        eprintln!("the desktop app could not be started: {}", error.kind());
    }
    started.is_ok()
}

fn desktop_app(host: &Path) -> io::Result<PathBuf> {
    let app = host.with_file_name(DESKTOP_EXE);
    // `symlink_metadata` refuses a link in place of the program.
    if std::fs::symlink_metadata(&app)?.is_file() {
        Ok(app)
    } else {
        Err(io::ErrorKind::NotFound.into())
    }
}

#[cfg(windows)]
fn start(app: &Path) -> io::Result<()> {
    use std::os::windows::io::{AsRawHandle, RawHandle};
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    // The browser may run this host in a job that ends with it.
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    const HANDLE_FLAG_INHERIT: u32 = 1;

    #[link(name = "kernel32")]
    extern "system" {
        fn SetHandleInformation(object: RawHandle, mask: u32, flags: u32) -> i32;
    }
    // Keep the browser's pipes out of the app, or they would stay open with it.
    for handle in [
        io::stdin().as_raw_handle(),
        io::stdout().as_raw_handle(),
        io::stderr().as_raw_handle(),
    ] {
        // SAFETY: these are this process's own standard handles. A missing one
        // only makes the call fail, which is harmless.
        unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
    }
    let launch = |flags: u32| {
        Command::new(app)
            .current_dir(app.parent().unwrap_or(Path::new(".")))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | flags)
            .spawn()
            .map(drop)
    };
    // A job that forbids breaking away refuses the flag.
    launch(CREATE_BREAKAWAY_FROM_JOB).or_else(|_| launch(0))
}

#[cfg(unix)]
fn start(app: &Path) -> io::Result<()> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    Command::new(app)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_file_beside_the_host_is_accepted() {
        let dir = std::env::temp_dir().join(format!("clipperfeed-launch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let host = dir.join("clipperfeed-native-host.exe");
        assert!(desktop_app(&host).is_err());
        std::fs::create_dir(dir.join(DESKTOP_EXE)).unwrap();
        assert!(desktop_app(&host).is_err());
        std::fs::remove_dir(dir.join(DESKTOP_EXE)).unwrap();
        std::fs::write(dir.join(DESKTOP_EXE), "").unwrap();
        assert_eq!(desktop_app(&host).unwrap(), dir.join(DESKTOP_EXE));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_program_starts_detached_and_a_bad_one_fails() {
        // `whoami` takes no arguments, prints one line to a closed output and ends.
        start(&PathBuf::from(r"C:\Windows\System32\whoami.exe")).unwrap();
        assert!(start(Path::new(r"C:\missing\program.exe")).is_err());
    }
}
