//! Supply the returned environment to WebviewWindowBuilder::with_environment.
#[cfg(windows)]
use webview2_com::{
    CoreWebView2EnvironmentOptions, CreateCoreWebView2EnvironmentCompletedHandler,
    Microsoft::Web::WebView2::Win32::*,
};
#[cfg(windows)]
use windows::{
    core::{HSTRING, PCWSTR},
    Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED},
};

#[cfg(windows)]
fn environment(folder: &HSTRING) -> Result<ICoreWebView2Environment, Box<dyn std::error::Error>> {
    let options = CoreWebView2EnvironmentOptions::default();
    let (tx, rx) = std::sync::mpsc::channel();
    unsafe {
        options.set_is_custom_crash_reporting_enabled(true);
        assert!(options.is_custom_crash_reporting_enabled());
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            folder,
            &ICoreWebView2EnvironmentOptions::from(options),
            &CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |status, env| {
                let _ = tx.send(status.map(|_| env));
                Ok(())
            })),
        )?;
    }
    Ok(webview2_com::wait_with_pump(rx)??.ok_or("Missing environment")?)
}

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    }
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir(&dir)?;
    let env = environment(&HSTRING::from(dir.as_os_str()))?;
    drop(env);
    std::fs::remove_dir_all(dir)?;
    println!("Custom crash reporting enabled at environment creation");
    Ok(())
}
#[cfg(not(windows))]
fn main() {}
