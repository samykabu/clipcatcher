//! Link the Visual C++ runtime statically and the Universal CRT, a part of Windows, dynamically.
//! A clean PC has no VCRUNTIME140.dll, and a browser gives no reason when its host cannot start.
//! tauri-build links the desktop app the same way. Full `crt-static` would also bring in a static
//! UCRT, which the OpenSSL libraries of this workspace are not built for.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    for lib in [
        "libvcruntimed", "vcruntime", "vcruntimed", "libcmtd", "msvcrt", "msvcrtd", "libucrt", "libucrtd",
    ] {
        println!("cargo:rustc-link-arg=/NODEFAULTLIB:{lib}.lib");
    }
    for lib in ["libcmt", "libvcruntime", "ucrt"] {
        println!("cargo:rustc-link-arg=/DEFAULTLIB:{lib}.lib");
    }
}
