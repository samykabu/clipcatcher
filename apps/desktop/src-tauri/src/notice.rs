//! A notification of Windows while notes are encrypted and the window is not there to show it: the
//! app in the tray, or minimised. It names the folder and counts, never a note, because others may
//! see the screen. On macOS and Linux nothing is shown outside the window.
use uuid::Uuid;

/// What is said of one folder at one moment.
pub(crate) struct Arrivals {
    pub id: Uuid,
    pub path: String,
    pub locked: bool,
    /// "working", "done", "held" or "idle", as in the event `folder-arrivals`.
    pub phase: String,
    pub done: usize,
    pub total: usize,
    pub held: usize,
}

#[derive(Debug, PartialEq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) struct Words {
    pub title: String,
    pub text: String,
    /// Percent and "12 of 24", while it goes on.
    pub progress: Option<(f64, String)>,
}

fn notes(n: usize) -> String {
    format!("{n} {}", if n == 1 { "note" } else { "notes" })
}
/// `None`: there is nothing to say.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn words(a: &Arrivals) -> Option<Words> {
    let folder = a.path.rsplit('/').next().unwrap_or(&a.path);
    Some(match a.phase.as_str() {
        "working" => Words {
            title: format!("Encrypting {} new {}", a.total, if a.total == 1 { "note" } else { "notes" }),
            text: format!("In the protected folder {folder}"),
            progress: Some((a.done as f64 / a.total.max(1) as f64, format!("{} of {}", a.done, a.total))),
        },
        "done" if a.done > 0 => Words {
            title: format!("{} encrypted", notes(a.done)),
            text: format!("{folder} is protected{}.", if a.locked { " and still locked" } else { "" }),
            progress: None,
        },
        "held" if a.held > 0 => Words {
            title: format!("{} in {folder} {} not encrypted yet", notes(a.held), if a.held == 1 { "is" } else { "are" }),
            text: "ClipCatcher keeps trying. Open it to see why.".into(),
            progress: None,
        },
        _ => return None,
    })
}

#[cfg(not(windows))]
pub(crate) fn arrivals(_: &tauri::AppHandle, _: Arrivals) {}

#[cfg(windows)]
pub(crate) use shown::arrivals;

#[cfg(windows)]
mod shown {
    use super::{words, Arrivals, Words};
    use crate::catalog::Catalog;
    use std::{
        collections::HashMap,
        sync::{mpsc, OnceLock},
    };
    use tauri::Manager;
    use uuid::Uuid;
    use windows::{
        core::{IInspectable, Interface, Result, HSTRING},
        Data::Xml::Dom::XmlDocument,
        Foundation::TypedEventHandler,
        UI::Notifications::{
            NotificationData, NotificationUpdateResult, ToastActivatedEventArgs, ToastNotification,
            ToastNotificationManager,
        },
    };

    const GROUP: &str = "arrivals";
    const HEAD: &str = r#"<toast launch="open"><visual><binding template="ToastGeneric"><text>{title}</text><text>{text}</text>"#;
    const BAR: &str = r#"<progress value="{value}" valueStringOverride="{count}" status="{percent}"/>"#;
    const TAIL: &str = r#"</binding></visual><actions><action content="Open ClipCatcher" arguments="open"/><action content="Dismiss" arguments="dismiss" activationType="system"/></actions><audio silent="true"/></toast>"#;

    /// Said from a thread that may hold the vault, and the window answers only when the main thread
    /// is free: whether it is seen is asked on a thread of its own.
    pub(crate) fn arrivals(app: &tauri::AppHandle, said: Arrivals) {
        static TELL: OnceLock<mpsc::Sender<Arrivals>> = OnceLock::new();
        let tell = TELL.get_or_init(|| {
            let (tell, hear) = mpsc::channel::<Arrivals>();
            let app = app.clone();
            std::thread::spawn(move || {
                let mut shown = HashMap::new();
                while let Ok(said) = hear.recv() {
                    // A computer that shows no notifications still encrypts.
                    let _ = show(&app, &mut shown, said);
                }
            });
            tell
        });
        let _ = tell.send(said);
    }

    fn seen(app: &tauri::AppHandle) -> bool {
        app.get_webview_window("main").is_some_and(|window| {
            window.is_visible().unwrap_or(false) && !window.is_minimized().unwrap_or(false)
        })
    }
    fn data(words: &Words) -> Result<NotificationData> {
        let data = NotificationData::new()?;
        let values = data.Values()?;
        let put = |key: &str, value: &str| values.Insert(&HSTRING::from(key), &HSTRING::from(value)).map(|_| ());
        put("title", &words.title)?;
        put("text", &words.text)?;
        if let Some((value, count)) = &words.progress {
            put("value", &format!("{value:.3}"))?;
            put("percent", &format!("{}%", (value * 100.0) as u32))?;
            put("count", count)?;
        }
        Ok(data)
    }

    /// `shown`: the notification of each folder. It is kept, because a click on it is only heard
    /// while it is. `None`: the person closed it, and this work is not shown again.
    fn show(
        app: &tauri::AppHandle,
        shown: &mut HashMap<Uuid, (bool, Option<ToastNotification>)>,
        said: Arrivals,
    ) -> Result<()> {
        let name = HSTRING::from(app.config().identifier.as_str());
        let (tag, group) = (HSTRING::from(said.id.simple().to_string()), HSTRING::from(GROUP));
        let held = said.phase == "held";
        let wanted = held || app.state::<Catalog>().arrival_notices();
        let Some(words) = words(&said).filter(|_| wanted && !seen(app)) else {
            if shown.remove(&said.id).is_some() {
                ToastNotificationManager::History()?.RemoveGroupedTagWithId(&tag, &group, &name)?;
            }
            return Ok(());
        };
        let notifier = ToastNotificationManager::CreateToastNotifierWithId(&name)?;
        let going = words.progress.is_some();
        match shown.get(&said.id) {
            // The work of before has ended: this is new work.
            Some((false, _)) | None => {}
            Some((true, None)) if !held => {
                if !going {
                    shown.remove(&said.id);
                }
                return Ok(());
            }
            Some((true, None)) => {}
            Some((true, Some(_))) => {
                let there = notifier.UpdateWithTagAndGroup(&data(&words)?, &tag, &group)?;
                if there == NotificationUpdateResult::NotificationNotFound && !held {
                    if going {
                        shown.insert(said.id, (true, None));
                    } else {
                        shown.remove(&said.id);
                    }
                    return Ok(());
                }
                if going {
                    return Ok(());
                }
            }
        }
        let xml = XmlDocument::new()?;
        xml.LoadXml(&HSTRING::from(format!("{HEAD}{}{TAIL}", if going { BAR } else { "" })))?;
        let toast = ToastNotification::CreateToastNotification(&xml)?;
        toast.SetTag(&tag)?;
        toast.SetGroup(&group)?;
        toast.SetData(&data(&words)?)?;
        let open = app.clone();
        toast.Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(move |_, args| {
            let said = args.as_ref().and_then(|args| args.cast::<ToastActivatedEventArgs>().ok());
            if said.and_then(|args| args.Arguments().ok()).is_none_or(|said| said != "dismiss") {
                let app = open.clone();
                let _ = open.run_on_main_thread(move || crate::show_main_window(&app));
            }
            Ok(())
        }))?;
        notifier.Show(&toast)?;
        shown.insert(said.id, (going, Some(toast)));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_notification_names_the_folder_and_counts() {
        let say = |phase: &str, done, total, held, locked| {
            words(&Arrivals { id: Uuid::nil(), path: "Home/Private".into(), locked, phase: phase.into(), done, total, held })
        };
        let working = say("working", 12, 24, 0, true).unwrap();
        assert_eq!(working.title, "Encrypting 24 new notes");
        assert_eq!(working.text, "In the protected folder Private");
        assert_eq!(working.progress, Some((0.5, "12 of 24".into())));
        let done = say("done", 24, 24, 0, true).unwrap();
        assert_eq!((done.title.as_str(), done.text.as_str()), ("24 notes encrypted", "Private is protected and still locked."));
        assert_eq!(say("done", 1, 1, 0, false).unwrap().text, "Private is protected.");
        assert_eq!(say("held", 5, 6, 1, false).unwrap().title, "1 note in Private is not encrypted yet");
        assert_eq!(say("idle", 0, 0, 0, false), None);
    }
}
