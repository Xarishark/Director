//! Small per-user preferences, separate from device presets.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preferences {
    #[serde(default)]
    pub hide_tv_setup_tip: bool,
    #[serde(default)]
    pub notify_scene_failures: bool,
    /// Keep steps that finished when a later scene step fails.
    #[serde(default)]
    pub keep_completed_changes: bool,
    /// How long scenes wait for a TV or audio device, and for waited apps (1–120 s).
    #[serde(default = "default_wait")]
    pub device_wait_seconds: u16,
    /// The Scenes page's "make your next scene" tip was dismissed.
    #[serde(default)]
    pub hide_next_scene_tip: bool,
    /// After a scene selects a TV input, keep switching back to it for this long when a TV
    /// box or console takes the input over (0–60 s, 0 = off). Only for TVs that report
    /// their input.
    #[serde(default = "default_input_guard")]
    pub tv_input_guard_seconds: u16,
    /// Ask GitHub for a newer Director version when the window opens.
    #[serde(default = "default_true")]
    pub check_for_updates: bool,
    /// When a scene's FPS limit can't be read or set (RTSS closed, NVIDIA driver refusing),
    /// apply the rest of the scene and leave the limit out.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skip_failed_fps_limit: bool,
}
fn default_true() -> bool {
    true
}
fn default_wait() -> u16 {
    30
}
fn default_input_guard() -> u16 {
    crate::tv::tv_input_guard::DEFAULT_SECONDS
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            hide_tv_setup_tip: false,
            notify_scene_failures: false,
            keep_completed_changes: false,
            device_wait_seconds: default_wait(),
            hide_next_scene_tip: false,
            tv_input_guard_seconds: default_input_guard(),
            check_for_updates: true,
            skip_failed_fps_limit: false,
        }
    }
}
impl Preferences {
    pub fn scene_policy(&self) -> crate::scene::scenes::ScenePolicy {
        crate::scene::scenes::ScenePolicy {
            keep_completed: self.keep_completed_changes,
            wait_seconds: self.device_wait_seconds.clamp(1, 120),
            input_guard_seconds: self
                .tv_input_guard_seconds
                .min(crate::tv::tv_input_guard::MAX_SECONDS),
            skip_failed_fps: self.skip_failed_fps_limit,
        }
    }
    pub fn audio_policy(&self) -> crate::audio::FailurePolicy {
        if self.keep_completed_changes {
            crate::audio::FailurePolicy::KeepChanges
        } else {
            crate::audio::FailurePolicy::Revert
        }
    }
}
/// The saved preferences, or the defaults when they can't be read (a run must not fail
/// because the preferences file is unreadable).
pub fn current() -> Preferences {
    path().and_then(|p| load(&p)).unwrap_or_default()
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u32,
    preferences: Preferences,
}
pub fn path() -> Result<PathBuf, String> {
    crate::storage::settings_path("preferences.json")
}
pub fn load(path: &Path) -> Result<Preferences, String> {
    let data = match std::fs::read(path) {
        Ok(data) => data,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Preferences::default()),
        Err(e) => return Err(format!("Could not read preferences: {e}")),
    };
    let document: Document = serde_json::from_slice(&data)
        .map_err(|_| "Preferences could not be read. The file was left unchanged.")?;
    if document.version != 1 {
        return Err(
            "These preferences require a newer Director version. The file was left unchanged."
                .into(),
        );
    }
    Ok(document.preferences)
}
pub fn save(path: &Path, expected: &Preferences, next: &Preferences) -> Result<(), String> {
    if load(path)? != *expected {
        return Err(
            "Preferences changed in another window. Reopen Director before changing them.".into(),
        );
    }
    crate::storage::write_document(
        path,
        &Document {
            version: 1,
            preferences: next.clone(),
        },
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preference_round_trip_rejects_stale_and_future_writes() {
        let path = std::env::temp_dir().join(format!(
            "director-preferences-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let initial = load(&path).unwrap();
        assert_eq!(initial.device_wait_seconds, 30);
        assert!(!initial.hide_next_scene_tip);
        assert_eq!(initial.tv_input_guard_seconds, 10);
        assert!(initial.check_for_updates);
        assert_eq!(initial.audio_policy(), crate::audio::FailurePolicy::Revert);
        let hidden = Preferences {
            hide_tv_setup_tip: true,
            notify_scene_failures: true,
            keep_completed_changes: true,
            device_wait_seconds: 45,
            hide_next_scene_tip: true,
            tv_input_guard_seconds: 0,
            check_for_updates: false,
            skip_failed_fps_limit: true,
        };
        save(&path, &initial, &hidden).unwrap();
        assert_eq!(load(&path).unwrap(), hidden);
        assert_eq!(hidden.scene_policy().input_guard_seconds, 0);
        assert!(hidden.scene_policy().skip_failed_fps);
        // Off is the default and isn't written, so older versions still read the file.
        let written = String::from_utf8(std::fs::read(&path).unwrap()).unwrap();
        assert!(written.contains("skip_failed_fps_limit"));
        save(&path, &hidden, &initial).unwrap();
        assert_eq!(load(&path).unwrap(), initial);
        let written = String::from_utf8(std::fs::read(&path).unwrap()).unwrap();
        assert!(!written.contains("skip_failed_fps_limit"));
        save(&path, &initial, &hidden).unwrap();
        assert!(save(&path, &initial, &initial).is_err());
        let future = br#"{"version":99,"preferences":{"hide_tv_setup_tip":false}}"#;
        std::fs::write(&path, future).unwrap();
        assert!(save(&path, &hidden, &initial).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), future);
        std::fs::write(&path, b"broken").unwrap();
        assert!(save(&path, &initial, &hidden).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"broken");
        std::fs::remove_file(path).unwrap();
    }
}
