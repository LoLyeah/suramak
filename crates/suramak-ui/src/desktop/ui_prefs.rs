//! `<data dir>/ui.toml`: how this window likes to look. Nothing here affects a
//! transcript, so a damaged or missing file simply means the defaults.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use suramak_core::paths;
use suramak_ui::deck::type_scale::desktop::SCALE_RANGE;

/// The sidebar's width limits.
pub const SIDEBAR_RANGE: std::ops::RangeInclusive<f32> = 240.0..=320.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiPrefs {
    /// Transcript text size, as a factor of the default.
    pub transcript_scale: f32,
    /// Show characters per line / per second beside each segment.
    pub subtitle_checks: bool,
    pub sidebar_width: f32,
    pub copy_timestamps: bool,
    pub copy_speakers: bool,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            transcript_scale: 1.0,
            subtitle_checks: false,
            sidebar_width: 264.0,
            copy_timestamps: false,
            copy_speakers: true,
        }
    }
}

impl UiPrefs {
    pub fn path() -> Option<PathBuf> {
        paths::data_dir().ok().map(|dir| dir.join("ui.toml"))
    }

    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| toml::from_str::<Self>(&text).ok())
            .unwrap_or_default()
            .sanitized()
    }

    /// A hand-edited file cannot push the layout out of its limits.
    fn sanitized(mut self) -> Self {
        let clamp = |value: f32, range: &std::ops::RangeInclusive<f32>, fallback: f32| {
            if value.is_finite() {
                value.clamp(*range.start(), *range.end())
            } else {
                fallback
            }
        };
        let defaults = Self::default();
        self.transcript_scale = clamp(
            self.transcript_scale,
            &SCALE_RANGE,
            defaults.transcript_scale,
        );
        self.sidebar_width = clamp(self.sidebar_width, &SIDEBAR_RANGE, defaults.sidebar_width);
        self
    }

    /// Writes the file atomically.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let text = toml::to_string_pretty(self).map_err(|err| err.to_string())?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
        let temp = path.with_extension(format!("toml.tmp{}", std::process::id()));
        std::fs::write(&temp, text).map_err(|err| err.to_string())?;
        suramak_core::fs_util::rename_with_retry(&temp, path).map_err(|err| {
            let _ = std::fs::remove_file(&temp);
            err.to_string()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferences_survive_a_restart_and_a_bad_file_means_defaults() {
        let dir = std::env::temp_dir().join(format!("suramak-prefs-{}", uuid::Uuid::new_v4()));
        let path = dir.join("ui.toml");
        assert_eq!(UiPrefs::load(&path), UiPrefs::default(), "no file yet");
        let prefs = UiPrefs {
            transcript_scale: 1.3,
            subtitle_checks: true,
            ..UiPrefs::default()
        };
        prefs.save(&path).expect("save");
        assert_eq!(UiPrefs::load(&path), prefs);
        std::fs::write(&path, "transcript_scale = 40.0\nsidebar_width = nan\n").unwrap();
        let repaired = UiPrefs::load(&path);
        assert_eq!(repaired.transcript_scale, *SCALE_RANGE.end());
        assert_eq!(repaired.sidebar_width, UiPrefs::default().sidebar_width);
        std::fs::write(&path, "not toml [").unwrap();
        assert_eq!(UiPrefs::load(&path), UiPrefs::default());
        let _ = std::fs::remove_dir_all(dir);
    }
}
