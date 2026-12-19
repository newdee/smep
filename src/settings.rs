//! User settings, kept in a small TOML file under the platform config dir.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::motion::Effects;
use crate::theme::PreviewTheme;

/// Overrides the config directory (mostly for tests and portable setups).
pub const DIR_ENV: &str = "SMEP_CONFIG_DIR";

/// Which panes the window shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ViewMode {
    /// The Markdown source alone.
    Source,
    /// Source on the left, rendered preview on the right.
    #[default]
    Split,
    /// The rendered document alone.
    Rendered,
}

impl ViewMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Source => "Source",
            Self::Split => "Split",
            Self::Rendered => "Rendered",
        }
    }
}

/// How wide the column of text runs in the page being read. What each
/// width measures depends on the theme's design (`Palette::measure`): in
/// rems in Blog ([`Self::rems`]), in ems of the larger body in Book.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TextWidth {
    /// Blog: 44 rem, the blog's column. Book: 32 em.
    Narrow,
    /// Blog: 56 rem. Book: 38 em, a book's measure.
    #[default]
    Medium,
    /// Blog: 72 rem. Book: 50 em.
    Wide,
    /// The whole pane, less its margins.
    Full,
}

impl TextWidth {
    pub const ALL: [Self; 4] = [Self::Narrow, Self::Medium, Self::Wide, Self::Full];

    pub fn label(self) -> &'static str {
        match self {
            Self::Narrow => "Narrow",
            Self::Medium => "Medium",
            Self::Wide => "Wide",
            Self::Full => "Full Width",
        }
    }

    /// The column's width in rems in the Blog design, or None for the
    /// whole pane.
    pub fn rems(self) -> Option<f32> {
        match self {
            Self::Narrow => Some(44.),
            Self::Medium => Some(56.),
            Self::Wide => Some(72.),
            Self::Full => None,
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub preview_theme: PreviewTheme,
    pub view_mode: ViewMode,
    /// Whether the menu bar in the title bar is shown.
    #[serde(default = "default_true")]
    pub menu_bar: bool,
    /// Whether the outline (the document's headings) is folded away to a
    /// strip. A new key: 0.1.12 and 0.1.13 wrote `outline = false` into
    /// every settings file they saved, whatever the user had chosen, so that
    /// key is ignored and the outline shows unless folded since.
    pub outline_folded: bool,
    /// How wide the text runs in the page being read.
    pub text_width: TextWidth,
    /// The deepest heading level the outline lists, 1 to 6 (6: all).
    pub outline_depth: u8,
    /// Whether the editors take Vim's keys (Normal, Insert, Visual modes).
    pub vim_mode: bool,
    /// The effects that are on (a table: it goes after the plain keys).
    pub effects: Effects,
    /// Where these settings live; `None` means they are never written.
    #[serde(skip)]
    pub path: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            preview_theme: PreviewTheme::default(),
            view_mode: ViewMode::default(),
            menu_bar: true,
            outline_folded: false,
            text_width: TextWidth::default(),
            outline_depth: crate::outline::ALL_LEVELS,
            vim_mode: false,
            effects: Effects::default(),
            path: None,
        }
    }
}

impl Settings {
    /// The config directory: `$SMEP_CONFIG_DIR`, else the platform config
    /// dir plus `smep`. The settings file and the user's export stylesheet
    /// and preamble live there.
    pub fn default_dir() -> Option<PathBuf> {
        match std::env::var_os(DIR_ENV) {
            Some(dir) => Some(PathBuf::from(dir)),
            None => Some(dirs::config_dir()?.join("smep")),
        }
    }

    /// The settings file, `settings.toml` in [`Self::default_dir`].
    pub fn default_path() -> Option<PathBuf> {
        Some(Self::default_dir()?.join("settings.toml"))
    }

    /// The directory these settings live in; `None` when they are never
    /// written (and nothing else is read from there either).
    pub fn dir(&self) -> Option<&Path> {
        self.path.as_deref().and_then(Path::parent)
    }

    /// Read the settings at the default path. A missing or unreadable file
    /// gives the defaults; a malformed one is reported and also ignored.
    pub fn load() -> Self {
        match Self::default_path() {
            Some(path) => Self::load_from(path),
            None => Self::default(),
        }
    }

    pub fn load_from(path: PathBuf) -> Self {
        let mut settings = match std::fs::read_to_string(&path) {
            Ok(text) => toml::from_str::<Settings>(&text).unwrap_or_else(|err| {
                eprintln!("smep: ignoring {}: {err}", path.display());
                Settings::default()
            }),
            Err(_) => Settings::default(),
        };
        settings.path = Some(path);
        settings
    }

    /// Write the settings to their path, creating the directory if needed.
    pub fn save(&self) -> io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = toml::to_string(self).map_err(io::Error::other)?;
        std::fs::write(path, text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(tag: &str) -> PathBuf {
        std::env::temp_dir()
            .join(format!("smep-settings-{tag}-{}", std::process::id()))
            .join("settings.toml")
    }

    #[test]
    fn a_missing_file_gives_defaults_with_the_path_kept() {
        let path = temp_path("missing");
        let settings = Settings::load_from(path.clone());
        assert_eq!(settings.preview_theme, PreviewTheme::System);
        assert_eq!(settings.path, Some(path));
    }

    #[test]
    fn save_then_load_round_trips_and_creates_the_directory() {
        let path = temp_path("roundtrip");
        let settings = Settings {
            preview_theme: PreviewTheme::Night,
            path: Some(path.clone()),
            ..Settings::default()
        };
        settings.save().unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap().trim(),
            "preview_theme = \"night\"\nview_mode = \"split\"\nmenu_bar = true\noutline_folded = false\ntext_width = \"medium\"\noutline_depth = 6\nvim_mode = false\n\n\
             [effects]\ncrossfade = true\ntranslucent = false\naccents = true\ncaret_glow = true\nline_glide = true\nink = true\noutline_follow = true\njump_flash = true\npage_entrance = true\nheading_anchors = true"
        );
        assert_eq!(Settings::load_from(path.clone()), settings);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn older_files_without_the_new_keys_still_load() {
        let settings: Settings = toml::from_str("preview_theme = \"sepia\"\n").unwrap();
        assert_eq!(settings.preview_theme, PreviewTheme::Sepia);
        assert_eq!(settings.view_mode, ViewMode::Split);
        assert!(settings.menu_bar);
        assert!(!settings.outline_folded, "the outline shows unless folded");
        assert_eq!(settings.text_width, TextWidth::Medium);
        assert_eq!(settings.outline_depth, 6, "every level");
        assert!(!settings.vim_mode, "Vim mode is asked for");
        assert_eq!(settings.effects, Effects::default(), "files before 0.1.21");
        let settings: Settings =
            toml::from_str("[effects]\ntranslucent = true\nink = false\n").unwrap();
        assert!(settings.effects.translucent && !settings.effects.ink);
        assert!(
            settings.effects.crossfade,
            "a key not written keeps its default"
        );
        // An effect from a later version is ignored, not an error.
        let settings: Settings = toml::from_str("[effects]\nsparkles = true\n").unwrap();
        assert_eq!(settings.effects, Effects::default());
        // A wrong type is a malformed file, as for every other key.
        assert!(toml::from_str::<Settings>("effects = 3\n").is_err());
        assert!(toml::from_str::<Settings>("[effects]\nink = \"yes\"\n").is_err());
        let settings: Settings = toml::from_str("outline_depth = 2\nvim_mode = true\n").unwrap();
        assert_eq!(settings.outline_depth, 2);
        assert!(settings.vim_mode);
        let settings: Settings =
            toml::from_str("outline_folded = true\ntext_width = \"full\"\n").unwrap();
        assert!(settings.outline_folded);
        assert_eq!(settings.text_width, TextWidth::Full);
        // What 0.1.12 and 0.1.13 wrote whatever the user chose: ignored.
        let settings: Settings = toml::from_str("outline = false\n").unwrap();
        assert!(!settings.outline_folded);
        let settings: Settings =
            toml::from_str("view_mode = \"rendered\"\nmenu_bar = false\n").unwrap();
        assert_eq!(settings.view_mode, ViewMode::Rendered);
        assert!(!settings.menu_bar);
    }

    #[test]
    fn a_malformed_file_is_ignored() {
        let path = temp_path("malformed");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "preview_theme = 42\n").unwrap();
        let settings = Settings::load_from(path.clone());
        assert_eq!(settings.preview_theme, PreviewTheme::System);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn unknown_keys_are_tolerated() {
        let settings: Settings = toml::from_str("future_key = true\n").unwrap();
        assert_eq!(settings, Settings::default());
    }

    #[test]
    fn no_path_means_save_is_a_no_op() {
        Settings::default().save().unwrap();
    }
}
