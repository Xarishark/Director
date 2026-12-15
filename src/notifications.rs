use crate::{
    diagnostics::{self, LastRun},
    preferences,
};
use std::{
    fs,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};
use windows::{
    Data::Xml::Dom::XmlDocument,
    UI::Notifications::{NotificationSetting, ToastNotification, ToastNotificationManager},
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
    core::HSTRING,
};

const APP_ID: &str = "Director.Desktop";
const PREFIX: &str = "director-run://result/";
const RETAINED: usize = 16;

fn valid_id(id: &str) -> bool {
    (1..=39).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_digit())
}

pub fn activation_id(uri: &str) -> Option<&str> {
    uri.strip_prefix(PREFIX).filter(|id| valid_id(id))
}

fn directory() -> Result<PathBuf, String> {
    Ok(diagnostics::folder()?.join("NotifiedRuns"))
}

pub fn read_run(id: &str) -> Result<Option<LastRun>, String> {
    if !valid_id(id) {
        return Err("Invalid run identifier.".into());
    }
    LastRun::read_file(&directory()?.join(format!("{id}.json")))
}

pub(crate) fn report(run: &LastRun) -> Result<(), String> {
    // Failed runs, and runs that applied but left something out (a skipped FPS limit).
    if (run.failed_stage.is_none() && !run.partial())
        || !preferences::load(&preferences::path()?)?.notify_scene_failures
    {
        return Ok(());
    }
    // CLI scene application holds the cross-process operation lock here.
    let id = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos()
        .to_string();
    let directory = directory()?;
    crate::storage::write_document(&directory.join(format!("{id}.json")), run)?;
    let mut records = fs::read_dir(&directory)
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter_map(|path| {
            if path.extension()?.to_str()? != "json" {
                return None;
            }
            let id = path.file_stem()?.to_str()?;
            valid_id(id).then(|| (id.parse::<u128>().unwrap_or_default(), path.clone()))
        })
        .collect::<Vec<_>>();
    records.sort_unstable_by_key(|(id, _)| *id);
    let excess = records.len().saturating_sub(RETAINED);
    for (_, file) in records.into_iter().take(excess) {
        fs::remove_file(file).map_err(|e| e.to_string())?;
    }
    show(run, &id).map_err(|e| e.to_string())
}

fn escape(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(180)
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Unpackaged desktop apps cannot read their notification setting: Windows
/// returns "Element not found" (0x80070490). Only skip the toast when Windows
/// clearly says it is turned off; otherwise Windows applies the user's choice.
fn allowed(setting: windows::core::Result<NotificationSetting>) -> bool {
    setting.map_or(true, |setting| setting == NotificationSetting::Enabled)
}

fn show(run: &LastRun, id: &str) -> windows::core::Result<()> {
    unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { RoUninitialize() };
        }
    }
    let _apartment = Apartment;
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))?;
    if !allowed(notifier.Setting()) {
        return Ok(());
    }
    let xml = XmlDocument::new()?;
    xml.LoadXml(&HSTRING::from(toast_xml(run, id)))?;
    notifier.Show(&ToastNotification::CreateToastNotification(&xml)?)
}

/// The failure toast: "NAME failed" as the title, the reason as the body, the step and
/// overall result as small attribution text, and a button that opens the run in Director.
fn toast_xml(run: &LastRun, id: &str) -> String {
    let (title, reason, context) = if run.partial() {
        // "“GAME” applied without its FPS limit." → the title, the skip reason underneath.
        (
            run.message.trim_end_matches('.').to_owned(),
            run.warnings.join(" "),
            "The rest of the scene was applied.".to_owned(),
        )
    } else {
        let reason = if run.details.is_empty() {
            run.message.clone()
        } else {
            run.details.join(" ")
        };
        let context = match (&run.failed_stage, run.details.is_empty()) {
            (Some(stage), false) => format!("{stage} · {}", run.message),
            (Some(stage), true) => stage.clone(),
            (None, _) => String::new(),
        };
        (format!("{} failed", run.name), reason, context)
    };
    format!(
        "<toast activationType=\"protocol\" launch=\"{PREFIX}{id}\"><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text><text placement=\"attribution\">{}</text></binding></visual><actions><action content=\"View details\" activationType=\"protocol\" arguments=\"{PREFIX}{id}\"/></actions></toast>",
        escape(&title),
        escape(&reason),
        escape(&context),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn activation_accepts_only_local_numeric_result_ids() {
        assert_eq!(activation_id("director-run://result/123"), Some("123"));
        for uri in [
            "director-run://result/../last-run",
            "director-run://result/",
            "director-run://result/1?arg=x",
            "https://result/1",
        ] {
            assert_eq!(activation_id(uri), None);
        }
        assert_eq!(escape("A & <B>"), "A &amp; &lt;B&gt;");
    }
    #[test]
    fn toast_leads_with_the_reason_and_links_to_the_run() {
        let mut run = LastRun {
            name: "GAME <1>".into(),
            completed_at: String::new(),
            failed_stage: Some("Checking current settings".into()),
            message: "Scene was not applied.".into(),
            details: vec!["RTSS is not running. Open RTSS to use its limiter.".into()],
            warnings: vec![],
        };
        let xml = toast_xml(&run, "42");
        assert!(xml.contains("<text>GAME &lt;1&gt; failed</text>"));
        assert!(xml.contains("<text>RTSS is not running. Open RTSS to use its limiter.</text>"));
        assert!(xml.contains(
            "<text placement=\"attribution\">Checking current settings · Scene was not applied.</text>"
        ));
        assert!(xml.contains("arguments=\"director-run://result/42\""));
        run.details.clear();
        let xml = toast_xml(&run, "42");
        assert!(xml.contains("<text>Scene was not applied.</text>"));
        assert!(xml.contains("<text placement=\"attribution\">Checking current settings</text>"));
        // Applied without the FPS limit: its own wording, still a notification.
        let partial = LastRun {
            failed_stage: None,
            message: "“GAME” applied without its FPS limit.".into(),
            details: vec![],
            warnings: vec!["FPS limit skipped: RTSS is not running.".into()],
            ..run
        };
        assert!(partial.partial());
        let xml = toast_xml(&partial, "7");
        assert!(xml.contains("<text>“GAME” applied without its FPS limit</text>"));
        assert!(xml.contains("<text>FPS limit skipped: RTSS is not running.</text>"));
        assert!(
            xml.contains(
                "<text placement=\"attribution\">The rest of the scene was applied.</text>"
            )
        );
    }
    #[test]
    fn unreadable_setting_still_shows_but_disabled_does_not() {
        let not_found =
            windows::core::Error::from_hresult(windows::core::HRESULT(0x8007_0490_u32 as i32));
        assert!(allowed(Err(not_found)));
        assert!(allowed(Ok(NotificationSetting::Enabled)));
        assert!(!allowed(Ok(NotificationSetting::DisabledForUser)));
        assert!(!allowed(Ok(NotificationSetting::DisabledByGroupPolicy)));
    }
}
