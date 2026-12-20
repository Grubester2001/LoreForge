//! The window's preferences, kept between runs in `preferences.json` in the per-user
//! configuration folder (`%APPDATA%\LoreForge` on Windows, `~/.config/LoreForge` on Linux).

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::reader::ReaderSettings;
use crate::theme::Theme;

/// The preferences file's name.
const FILE_NAME: &str = "preferences.json";
/// The folder it is kept in, inside the configuration folder.
const APP_FOLDER: &str = "LoreForge";

/// What the window remembers between runs.
///
/// Unknown or missing fields take their defaults (`#[serde(default)]`), so a file written by
/// an older or newer version still loads.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    /// The colour theme.
    pub theme: Theme,
    /// The zoom factor.
    pub zoom: f32,
    /// The library open when the window last closed, opened again at start.
    pub last_library: Option<PathBuf>,
    /// Whether books are shown as a grid of covers rather than a table.
    pub cover_grid: bool,
    /// How the reader shows text.
    pub reader: ReaderSettings,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            theme: Theme::default(),
            zoom: 1.0,
            last_library: None,
            cover_grid: false,
            reader: ReaderSettings::default(),
        }
    }
}

impl Preferences {
    /// Where the preferences are kept, or `None` on a system without a configuration folder.
    #[must_use]
    pub fn default_path() -> Option<PathBuf> {
        dirs::config_dir().map(|folder| folder.join(APP_FOLDER).join(FILE_NAME))
    }

    /// Read the preferences at `path`. A missing file gives the defaults; an unreadable one
    /// is logged and gives the defaults too, so a damaged file never stops the window opening.
    ///
    /// # Arguments
    ///
    /// * `path` - The preferences file.
    #[must_use]
    pub fn load(path: &Path) -> Self {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Self::default(),
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "preferences not read");
                return Self::default();
            }
        };
        serde_json::from_str(&text).unwrap_or_else(|error| {
            tracing::warn!(path = %path.display(), %error, "preferences not understood");
            Self::default()
        })
    }

    /// Write the preferences to `path`, creating its folder. The file is written beside the
    /// old one and then renamed over it, so a crash mid-write leaves the old file whole.
    ///
    /// # Arguments
    ///
    /// * `path` - The preferences file.
    ///
    /// # Errors
    ///
    /// Returns the I/O error if the folder or file cannot be written.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let text = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        let partial = path.with_extension("json.partial");
        std::fs::write(&partial, text)?;
        std::fs::rename(&partial, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferences_survive_a_save_and_load() {
        let folder = tempfile::tempdir().expect("temp dir");
        let path = folder.path().join("nested").join(FILE_NAME);
        let preferences = Preferences {
            theme: Theme::DarkBlue,
            zoom: 1.5,
            last_library: Some(PathBuf::from("books")),
            cover_grid: true,
            reader: ReaderSettings {
                text_scale: 1.3,
                margin: 40,
                ..ReaderSettings::default()
            },
        };

        preferences.save(&path).expect("save");

        assert_eq!(Preferences::load(&path), preferences);
    }

    #[test]
    fn missing_damaged_or_partial_files_fall_back_to_defaults() {
        let folder = tempfile::tempdir().expect("temp dir");
        let path = folder.path().join(FILE_NAME);
        assert_eq!(Preferences::load(&path), Preferences::default());

        std::fs::write(&path, "{ not json").expect("write");
        assert_eq!(Preferences::load(&path), Preferences::default());

        std::fs::write(&path, r#"{"zoom": 2.0, "future_setting": 1}"#).expect("write");
        let loaded = Preferences::load(&path);
        assert!((loaded.zoom - 2.0).abs() < f32::EPSILON);
        assert_eq!(loaded.theme, Theme::default());
    }
}
