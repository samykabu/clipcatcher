use super::*;
use crate::pdf::{commands as pdf_cmd, PdfJobs};
use std::sync::atomic::{AtomicBool, Ordering};
use tauri_plugin_dialog::DialogExt;

static CHECK: Mutex<Option<Value>> = Mutex::new(None);
static STOP: AtomicBool = AtomicBool::new(false);
pub(crate) fn close_session() {
    stop_feeds();
    CHECK.lock().unwrap().take();
}
pub(crate) fn checking() -> bool {
    CHECK
        .lock()
        .is_ok_and(|j| j.as_ref().is_some_and(|v| v["phase"] == "running"))
}
fn publish(app: &tauri::AppHandle, job: &Value) {
    if let Ok(mut slot) = CHECK.lock() {
        if !slot.as_ref().is_some_and(|active| active["id"] == job["id"]) {
            return;
        }
        *slot = Some(job.clone())
    }
    let _ = app.emit("job-changed", json!({"job":job}));
}
pub(crate) fn job_command(app: &tauri::AppHandle, cmd: &str, r: &Value) -> Reply<Value> {
    let c = app.state::<Catalog>();
    if cmd == "feeds_check" {
        let epoch = c.epoch();
        let s = bound(&app.state::<AppStateHandle>(), &c, r, epoch)?.clone_state().map_err(failure)?;
        let titles = reader::titles(&s)?;
        let ids = if r.get("ids").is_some() {
            strings(r, "ids")?
        } else {
            titles.keys().cloned().collect()
        };
        if ids.iter().any(|id| !titles.contains_key(id)) {
            return Err(missing());
        }
        let mut job = json!({"id":uuid::Uuid::new_v4(),"kind":"feeds_check","vaultId":c.active(),"phase":"running","done":0,"total":ids.len(),"current":null,"canPause":false,"startedAt":chrono::Utc::now().timestamp(),"error":null});
        {
            let mut slot = CHECK.lock().map_err(failure)?;
            if epoch != c.epoch() || s.feed.stop.is_cancelled() { return Err(crate::catalog::changed()); }
            if slot.as_ref().is_some_and(|j| j["phase"] == "running") {
                return Err(ClipError::new("vault_busy", "Feeds are being checked."));
            }
            STOP.store(false, Ordering::Release);
            *slot = Some(job.clone());
        }
        publish(app, &job);
        let result = job.clone();
        let app = app.clone();
        // The check belongs to the session: it goes on when a protected folder is locked.
        let epoch = c.session_epoch();
        tauri::async_runtime::spawn(async move {
            let mut failed = false;
            for (i, id) in ids.into_iter().enumerate() {
                if app.state::<Catalog>().session_epoch()!=epoch {return}
                if STOP.load(Ordering::Acquire) {
                    break;
                }
                failed |= poll_failed(s.feed.poll(&id).await);
                if app.state::<Catalog>().session_epoch()!=epoch {return}
                job["done"] = json!(i + 1);
                publish(&app, &job)
            }
            if app.state::<Catalog>().session_epoch()!=epoch {return}
            job["phase"] = json!(if STOP.load(Ordering::Acquire) {
                "cancelled"
            } else if failed {
                "failed"
            } else {
                "done"
            });
            if failed && job["phase"] == "failed" {
                job["error"] =
                    json!({"code":"offline","message":"Some feeds could not be checked."})
            }
            publish(&app, &job);
            changed(&app, &["feeds", "articles", "home"])
        });
        return Ok(result);
    }
    let mut jobs = vec![];
    if let Some(job)=crate::migration::folder_job::current(&c)? {jobs.push(job)}
    if let Some(job)=crate::migration::current(&c){jobs.push(job)}
    let pdf = crate::session::Current::<PdfJobs>::get(app);
    if cmd == "job_cancel" {
        if let Some(job)=crate::migration::folder_job::control(app,cmd,r)? {return Ok(job)}
        let id = key(r, "jobId")?;
        if let Some(job) = CHECK
            .lock()
            .map_err(failure)?
            .as_ref()
            .filter(|j| j["id"] == id)
        {
            stop_feeds();
            return Ok(job.clone());
        }
        let job = pdf
            .as_ref()
            .and_then(|p| p.cancel(id))
            .filter(|j| json!(j)["id"] == id)
            .ok_or_else(missing)?;
        return Ok(pdf_job_value(json!(job), &c));
    }
    if r["vaultId"].is_string() {
        if let Some(job) = CHECK.lock().map_err(failure)?.clone() {
            jobs.push(job)
        }
        if let Some(job) = pdf.and_then(|p| p.status()) {
            jobs.push(pdf_job_value(json!(job), &c))
        }
    }
    Ok(json!(jobs))
}
pub(crate) fn stop_feeds() {
    STOP.store(true, Ordering::Release)
}
pub(crate) fn pdf_job_value(mut v: Value, c: &Catalog) -> Value {
    if v.is_null() {
        return v;
    }
    v["kind"] = json!("pdf");
    v["vaultId"] = json!(c.active());
    v["canPause"] = json!(false);
    v["current"] = v["clipTitle"].clone();
    if v["phase"] == "reading" || v["phase"] == "saving" {
        v["phase"] = json!("running")
    }
    if !v["error"].is_null() {
        v["error"] = json!({"code":"storage_failure","message":"The PDF could not be saved."})
    }
    v
}
pub(super) async fn pdf_bound(app: &tauri::AppHandle, cmd: &str, r: &Value, epoch: i64) -> Reply<Value> {
    let jobs = crate::session::Current::<PdfJobs>::get(app)
        .ok_or_else(|| ClipError::new("not_allowed", "Enable Clip to PDF first."))?;
    let c = app.state::<Catalog>();
    let handle = &bound(&app.state::<AppStateHandle>(), &c, r, epoch)?;
    let document = json!({"pluginId":"dev.clipperfeed.clip-to-pdf","command":"save-pdf","title":r["title"],"clipIds":r["clipIds"],"look":r["look"]});
    let id = || key(r, "jobId").map(String::from);
    match cmd {
        "pdf_plan" => {
            let state=handle.clone_state().map_err(failure)?;
            let handle_db=state.feed.db_path.clone();
            let prefs = settings(&state)?;
            let plan = json!(
                pdf_cmd::pdf_prepare(
                    handle,
                    jobs,
                    serde_json::from_value(r["source"].clone()).map_err(|_| invalid())?
                )
                .await?
            );
            let mut answer = plan_value(plan, &prefs);
            answer["plainWarning"] = json!(clipperfeed_core::storage::vault_encrypted(&handle_db) || c.guards_pictures());
            Ok(answer)
        }
        "pdf_pages" => {
            let pages = json!(
                pdf_cmd::pdf_preview(
                    handle,
                    jobs,
                    serde_json::from_value(document).map_err(|_| invalid())?,
                    key(r, "clipId")?.into()
                )
                .await?
            );
            Ok(pages_value(pages))
        }
        "pdf_make" => {
            let order = json!({"document":document,"folder":r["folder"],"fileName":r["fileName"],"existing":r["existing"],"replaceToken":r["replaceToken"]});
            let mut response = json!(
                pdf_cmd::pdf_start(
                    handle,
                    jobs,
                    serde_json::from_value(order).map_err(|_| invalid())?
                )
                .await?
            );
            if response["kind"] == "started" {
                response["job"] = pdf_job_value(response["job"].take(), &c)
            }
            Ok(response)
        }
        "pdf_job" => Ok(pdf_job_value(json!(jobs.status()), &c)),
        "pdf_stop" => Ok(pdf_job_value(json!(jobs.cancel(&id()?)), &c)),
        "pdf_again" => Ok(pdf_job_value(
            json!(pdf_cmd::pdf_retry(handle, jobs, id()?).await?),
            &c,
        )),
        "pdf_show" => {
            match key(r, "how")? {
                "open" => pdf_cmd::pdf_open(jobs, id()?)?,
                "reveal" => pdf_cmd::pdf_reveal(jobs, id()?)?,
                _ => return Err(invalid()),
            }
            Ok(Value::Null)
        }
        _ => Err(invalid()),
    }
}
fn browser(name: &str, cmd: &str) -> Reply<Value> {
    if !matches!(clipperfeed_core::paths::profile(), Ok(None)) {
        return Err(ClipError::new("unsupported", "Separate profiles cannot manage browser registration."));
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let vendor = match name {
            "chrome" => "Google\\Chrome",
            "edge" => "Microsoft\\Edge",
            _ => return Err(invalid()),
        };
        let k = format!("HKCU\\Software\\{vendor}\\NativeMessagingHosts\\com.clipperfeed.host");
        let path = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or_else(invalid)?)
            .join(vendor)
            .join("User Data\\NativeMessagingHosts\\com.clipperfeed.host.json");
        let reg = |args: &[&str]| {
            std::process::Command::new("reg.exe")
                .creation_flags(0x08000000)
                .args(args)
                .output()
                .map(|o| o.status.success())
                .map_err(failure)
        };
        return registration(name,cmd,&k,&path,reg);
    }
    #[cfg(unix)]
    {
        let home = std::env::home_dir().ok_or_else(invalid)?;
        #[cfg(target_os = "macos")]
        let root = home.join("Library/Application Support").join(match name {
            "chrome" => "Google/Chrome",
            "edge" => "Microsoft Edge",
            _ => return Err(invalid()),
        });
        #[cfg(target_os = "linux")]
        let root = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from)
            .filter(|path| path.is_absolute()).unwrap_or_else(|| home.join(".config"))
            .join(match name {
                "chrome" => "google-chrome",
                "edge" => "microsoft-edge",
                _ => return Err(invalid()),
            });
        let host = std::env::current_exe().map_err(failure)?.with_file_name("clipperfeed-native-host");
        unix_registration(name, cmd, &root.join("NativeMessagingHosts"), &host)
    }
}

#[cfg(unix)]
fn unix_registration(name: &str, cmd: &str, dir: &Path, host: &Path) -> Reply<Value> {
    let path = dir.join("com.clipperfeed.host.json");
    let ids: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"), "/../../../scripts/extension-ids.json"
    ))).map_err(failure)?;
    let origins: Vec<_> = ids.as_object().ok_or_else(invalid)?.values()
        .filter_map(Value::as_str).filter(|id| !id.is_empty())
        .map(|id| format!("chrome-extension://{id}/")).collect();
    let manifest = json!({"name":"com.clipperfeed.host","type":"stdio","path":host,
        "description":"ClipCatcher browser bridge","allowed_origins":origins});
    let existing = match std::fs::read(&path) {
        Ok(bytes) => Some(serde_json::from_slice::<Value>(&bytes).map_err(failure)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(failure(e)),
    };
    let mut registered = existing.as_ref() == Some(&manifest) && host.is_file();
    if cmd != "browser_connections" && existing.as_ref().is_some_and(|m|
        m["name"] != manifest["name"] || m["path"] != manifest["path"]) {
        return Err(ClipError::new("unsupported", "Another installation owns this browser connection."));
    }
    if cmd == "browser_connect" && !registered {
        if !host.is_file() {
            return Err(ClipError::new("unsupported", "Install the browser host first."));
        }
        std::fs::create_dir_all(dir).map_err(failure)?;
        let temp = dir.join(uuid::Uuid::new_v4().to_string());
        std::fs::write(&temp, manifest.to_string()).map_err(failure)?;
        std::fs::rename(temp, path).map_err(failure)?;
        registered = true;
    } else if cmd == "browser_disconnect" && existing.is_some() {
        std::fs::remove_file(path).map_err(failure)?;
        registered = false;
    }
    Ok(json!({"browser":name,"registered":registered,"connected":false,"lastSeenAt":null,"extensionVersion":null}))
}
#[cfg(any(windows, test))]
fn registration(name:&str,cmd:&str,k:&str,path:&Path,reg:impl Fn(&[&str])->Reply<bool>)->Reply<Value> {
        if cmd == "browser_connect" {
            if !path.is_file() {
                return Err(ClipError::new(
                    "unsupported",
                    "Install the browser host first.",
                ));
            }
            if !reg(&["add", &k, "/ve", "/d", &path.to_string_lossy(), "/f"])? {
                return Err(failure("registry"));
            }
        } else if cmd == "browser_disconnect"
            && reg(&["query", &k, "/ve"])?
            && !reg(&["delete", &k, "/ve", "/f"])?
        {
            return Err(failure("registry"));
        }
        return Ok(
            json!({"browser":name,"registered":reg(&["query",&k,"/ve"])?,"connected":false,"lastSeenAt":null,"extensionVersion":null}),
        );
}

#[cfg(test)]
pub(super) fn registration_samples(base:&Path, answers:&mut Value) {
    let path=base.join("manifest.json");
    std::fs::write(&path,"{}").unwrap();
    answers["browser_connections"] = json!(["chrome","edge"].map(|name|
        registration(name,"browser_connections","synthetic",&path,|_| Ok(false)).unwrap()));
    let registered=std::cell::Cell::new(false);
    for cmd in ["browser_connect","browser_disconnect"] {
        answers[cmd]=registration("edge",cmd,"synthetic",&path,|args|{
            match args[0] {
                "query"=>return Ok(registered.get()),
                "add"=>registered.set(true),
                "delete"=>registered.set(false),
                _=>panic!()
            }
            Ok(true)
        }).unwrap();
        assert_eq!(answers[cmd]["registered"],cmd=="browser_connect");
    }
}
/// What this build offers the window. The installed app has no profile of its own, so nothing here
/// may depend on one (`CLIPPERFEED_PROFILE_DIR`), on a debug build or on a probe.
pub(crate) fn features(hello: bool) -> Value {
    json!({"vaults":true,"encryption":true,"migration":true,"hello":hello,"catalog":option_env!("CLIPPERFEED_CATALOG_URL").is_some(),"pluginsInEncryptedVaults":true,"clipFromAddress":true,"agentVaultAccess":true})
}
/// The features as a process without a profile sees them, and as one with a profile does.
#[test]
fn features_do_not_depend_on_the_test_profile() {
    const CHILD: &str = "CF_FEATURES_CHILD";
    if std::env::var_os(CHILD).is_some() {
        println!("features={}", features(false));
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let said = |profile: Option<&Path>| {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child.args(["features_do_not_depend_on_the_test_profile", "--nocapture", "--test-threads=1"]).env(CHILD, "1")
            .env_remove("CLIPPERFEED_PROFILE_DIR").env_remove("CF_PROBE_ROOT");
        if let Some(dir) = profile {
            child.env("CLIPPERFEED_PROFILE_DIR", dir).env("CF_PROBE_ROOT", dir);
        }
        let out = child.output().unwrap();
        assert!(out.status.success());
        let text = String::from_utf8(out.stdout).unwrap();
        let line = text.lines().find_map(|line| line.split_once("features=")).unwrap().1;
        serde_json::from_str::<Value>(line.trim()).unwrap()
    };
    let shipped = said(None);
    assert_eq!(shipped, said(Some(&temp.path().join("profile-features"))));
    assert_eq!(shipped, features(false));
    // Every feature a build can have without Windows Hello or a catalog address is on.
    for (name, on) in shipped.as_object().unwrap() {
        assert!(matches!(name.as_str(), "hello" | "catalog") || on == true, "{name}");
    }
    assert_eq!(shipped["migration"], true);
}
pub(crate) fn application(app: &tauri::AppHandle, cmd: &str, r: &Value) -> Reply<Value> {
    let c = app.state::<Catalog>();
    match cmd {
        "app_info" => Ok(
            json!({"version":env!("CARGO_PKG_VERSION"),"dataFolder":services::shown_path(&c.base),"setupDone":crate::catalog::manage(app,&c,"app_settings_get",json!({}))?["setupDone"],"features":features(crate::hello::check())}),
        ),
        "app_open_address" => {
            crate::open_url(app.clone(), key(r, "url")?.into()).map_err(|_| invalid())?;
            Ok(Value::Null)
        }
        "app_reveal_data_folder" => {
            open::that(&c.base).map_err(failure)?;
            Ok(Value::Null)
        }
        "browser_connections" => Ok(json!([browser("chrome", cmd)?, browser("edge", cmd)?])),
        "browser_connect" | "browser_disconnect" => {
            let item = browser(key(r, "browser")?, cmd)?;
            let _ = app.emit(
                "browser-changed",
                json!({"connections":application(app,"browser_connections",r)?}),
            );
            Ok(item)
        }
        _ => {
            let pdf = (cmd == "app_pick_folder" && r["title"] == "Save PDF in")
                .then(|| crate::session::Current::<PdfJobs>::get(app)).flatten();
            #[cfg(debug_assertions)]
            if cmd == "app_pick_folder" && crate::probing() {
                let answer = crate::catalog::probe_outside(cmd).ok_or_else(invalid)?;
                if let (Some(jobs), Some(path)) = (&pdf, answer["path"].as_str()) {
                    jobs.picked_folder(path.into());
                }
                return Ok(answer);
            }
            let mut dialog = app.dialog().file();
            if let Some(t) = r["title"].as_str() {
                dialog = dialog.set_title(t)
            }
            if let Some(p) = r["startIn"].as_str() {
                dialog = dialog.set_directory(p)
            }
            if let Some(n) = r["suggestedName"].as_str() {
                dialog = dialog.set_file_name(n)
            }
            if r.get("extensions").is_some() {
                let exts = strings(r, "extensions")?;
                dialog = dialog.add_filter(
                    "Files",
                    &exts.iter().map(String::as_str).collect::<Vec<_>>(),
                )
            }
            let path = if cmd == "app_pick_folder" {
                dialog.blocking_pick_folder()
            } else if r["save"] == true {
                dialog.blocking_save_file()
            } else {
                dialog.blocking_pick_file()
            };
            let path = path.map(|p| p.into_path()).transpose().map_err(failure)?;
            if let (Some(jobs), Some(folder)) = (pdf, &path) {
                jobs.picked_folder(folder.clone());
            }
            Ok(json!({"path":path}))
        }
    }
}

pub(crate) fn plan_value(mut plan: Value, prefs: &Value) -> Value {
    plan["plainWarning"] = json!(false);
    if prefs["exportFolder"]
        .as_str()
        .is_some_and(|p| !p.is_empty())
    {
        plan["saveFolder"] = prefs["exportFolder"].clone()
    }
    plan
}
pub(crate) fn pages_value(mut pages: Value) -> Value {
    pages["pages"] = json!(["cover", "contents", "clip"]
        .iter()
        .filter(|k| pages[**k].as_str().is_some_and(|s| !s.is_empty()))
        .count());
    pages
}

fn poll_failed(result: Result<crate::services::FeedStatus, String>) -> bool {
    !result.is_ok_and(|status| status.ok)
}

#[test]
fn regression_http_error_fails_check() {
    assert!(poll_failed(Ok(crate::services::FeedStatus {
        subscription_id: "gone".into(), ok: false, status_code: Some(410), new_entries: 0, error: None,
    })));
}
