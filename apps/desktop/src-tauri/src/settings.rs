//! Non-secret preferences, stored as JSON in the app's config dir.
//! Spaces (keys, access tokens) live in their own file, see `spaces`.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// `CommandOrControl` is Cmd on macOS and Ctrl on Windows.
pub const DEFAULT_HOTKEY: &str = "CommandOrControl+Shift+Space";
pub const DEFAULT_TTL_SECS: u64 = 15 * 60;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub device_name: String,
    pub hotkey: String,
    /// Preselected expiry in the Spotlight TTL dropdown.
    pub default_ttl_secs: u64,
    /// The hotkey does nothing while a full-screen app (a game, say) is in
    /// front, see `fullscreen`.
    pub ignore_hotkey_in_fullscreen: bool,
    /// Spotlight hides itself after copying or sending a clip, so you can
    /// paste right away in the app that was in front.
    pub hide_after_use: bool,
    /// The space Spotlight shows, by `Space::id` (not a secret, unlike the
    /// spaces in `spaces.json`). The first space if it's unset or gone.
    pub active_space: Option<String>,
    /// For the dots on spaces with new clips: by `Space::id`, the newest
    /// clip id listed while the space was shown (see `has_new`).
    pub seen: BTreeMap<String, String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            device_name: gethostname::gethostname().to_string_lossy().into_owned(),
            hotkey: DEFAULT_HOTKEY.into(),
            default_ttl_secs: DEFAULT_TTL_SECS,
            ignore_hotkey_in_fullscreen: true,
            hide_after_use: true,
            active_space: None,
            seen: BTreeMap::new(),
        }
    }
}

/// Whether a space has clips its dot should show, from the newest clip id
/// its relay lists and the newest one seen while it was shown (clip ids are
/// ULIDs, so newer ones sort later). The second value is what `seen` becomes:
/// a space checked for the first time records what's there as seen, so
/// joining a space doesn't light up its dot.
pub fn has_new(newest: Option<&str>, seen: Option<&str>) -> (bool, Option<String>) {
    match (newest, seen) {
        (newest, None) => (false, Some(newest.unwrap_or_default().to_owned())),
        (Some(newest), Some(seen)) => (newest > seen, None),
        (None, Some(_)) => (false, None),
    }
}

/// `seen` after the shown space listed `newest`: never backwards.
pub fn seen_after_showing(newest: Option<&str>, seen: Option<&str>) -> Option<String> {
    match (newest, seen) {
        (Some(newest), Some(seen)) if newest <= seen => None,
        (Some(newest), _) => Some(newest.to_owned()),
        (None, None) => Some(String::new()),
        (None, Some(_)) => None,
    }
}

pub struct SettingsFile {
    path: PathBuf,
}

impl SettingsFile {
    pub fn new(config_dir: &Path) -> Self {
        Self {
            path: config_dir.join("settings.json"),
        }
    }

    /// Missing or unreadable settings fall back to defaults rather than
    /// keeping the app from starting.
    pub fn load(&self) -> Settings {
        match std::fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
                tracing::warn!(path = %self.path.display(), error = %e, "ignoring corrupt settings");
                Settings::default()
            }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Settings::default(),
            Err(e) => {
                tracing::warn!(path = %self.path.display(), error = %e, "can't read settings");
                Settings::default()
            }
        }
    }

    /// Written to a temp file and renamed, so a crash can't leave half a file.
    pub fn save(&self, settings: &Settings) -> io::Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(settings)?)?;
        std::fs::rename(&tmp, &self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_defaults_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        let file = SettingsFile::new(dir.path());
        assert_eq!(file.load(), Settings::default());

        let settings = Settings {
            device_name: "MacBook".into(),
            hotkey: "Alt+Space".into(),
            default_ttl_secs: 3600,
            ignore_hotkey_in_fullscreen: false,
            hide_after_use: false,
            active_space: Some("0123456789abcdef".into()),
            seen: BTreeMap::from([("0123456789abcdef".into(), "01J".into())]),
        };
        file.save(&settings).unwrap();
        assert_eq!(file.load(), settings);
    }

    #[test]
    fn fills_in_fields_added_by_newer_versions() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("settings.json"), r#"{"device_name":"PC"}"#).unwrap();
        let settings = SettingsFile::new(dir.path()).load();
        assert_eq!(settings.device_name, "PC");
        assert_eq!(settings.hotkey, DEFAULT_HOTKEY);
        assert!(settings.ignore_hotkey_in_fullscreen);
        assert!(settings.hide_after_use);
    }

    #[test]
    fn new_clips_since_a_space_was_shown() {
        // First look: what's there counts as seen.
        assert_eq!(has_new(Some("01B"), None), (false, Some("01B".into())));
        assert_eq!(has_new(None, None), (false, Some(String::new())));
        assert_eq!(has_new(Some("01B"), Some("")), (true, None));
        assert_eq!(has_new(Some("01C"), Some("01B")), (true, None));
        assert_eq!(has_new(Some("01B"), Some("01B")), (false, None));
        // Deleted or expired since.
        assert_eq!(has_new(Some("01A"), Some("01B")), (false, None));
        assert_eq!(has_new(None, Some("01B")), (false, None));

        assert_eq!(
            seen_after_showing(Some("01C"), Some("01B")),
            Some("01C".into())
        );
        assert_eq!(seen_after_showing(Some("01A"), Some("01B")), None);
        assert_eq!(seen_after_showing(None, Some("01B")), None);
        assert_eq!(seen_after_showing(None, None), Some(String::new()));
    }

    #[test]
    fn corrupt_file_falls_back_to_defaults() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("settings.json"), b"{not json").unwrap();
        assert_eq!(SettingsFile::new(dir.path()).load(), Settings::default());
    }
}
