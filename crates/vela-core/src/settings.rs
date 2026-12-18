//! Preferences shared by the desktop application.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::appearance::AppearanceSettings;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TerminalColorSource {
    #[default]
    Theme,
    #[serde(alias = "kitty")]
    Imported,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TerminalConfigSource {
    Kitty,
    Ghostty,
    Alacritty,
    Foot,
    Wezterm,
    None,
    #[default]
    #[serde(other)]
    Auto,
}

/// Files view preferences. Widths are logical pixels; Name takes remaining space.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SortColumn {
    #[default]
    Name,
    Size,
    Modified,
    Permissions,
    /// Remote panes only.
    Owner,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct FileSort {
    pub column: SortColumn,
    pub descending: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct ColumnWidths {
    pub size: f32,
    pub modified: f32,
    pub permissions: f32,
    pub owner: f32,
}

impl Default for ColumnWidths {
    fn default() -> Self {
        Self {
            size: 65.,
            modified: 122.,
            permissions: 79.,
            owner: 128.,
        }
    }
}

fn bounded(value: f32, default: f32, min: f32, max: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        default
    }
}

impl ColumnWidths {
    pub fn clamped(self) -> Self {
        Self {
            size: bounded(self.size, 65., 48., 240.),
            modified: bounded(self.modified, 122., 80., 300.),
            permissions: bounded(self.permissions, 79., 72., 240.),
            owner: bounded(self.owner, 128., 64., 240.),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct FilePaneSettings {
    pub widths: ColumnWidths,
    pub sort: FileSort,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct FilesSettings {
    pub split_ratio: f32,
    pub left: FilePaneSettings,
    pub right: FilePaneSettings,
}

impl Default for FilesSettings {
    fn default() -> Self {
        Self {
            split_ratio: 0.5,
            left: FilePaneSettings::default(),
            right: FilePaneSettings::default(),
        }
    }
}

impl FilesSettings {
    pub fn clamped(mut self) -> Self {
        self.split_ratio = bounded(self.split_ratio, 0.5, 0.15, 0.85);
        self.left.widths = self.left.widths.clamped();
        self.right.widths = self.right.widths.clamped();
        self
    }

    pub fn effective_ratio(self, width: f32) -> f32 {
        let min = (200. / width.max(1.)).min(0.5);
        self.clamped().split_ratio.clamp(min, 1. - min)
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Settings {
    pub files: FilesSettings,
    pub editor: Option<PathBuf>,
    /// Installed terminal preset ID. When absent, prefer Kitty.
    pub external_terminal: Option<String>,
    pub terminal_config: TerminalConfigSource,
    /// Global SSH agent socket. When absent, the first detected Bitwarden
    /// socket is used, if any.
    pub agent_socket: Option<PathBuf>,
    /// Terminal font size in points. When absent, use the imported configuration.
    pub terminal_font_size: Option<f32>,
    /// Whether selecting terminal text copies it. When absent, use the imported configuration.
    pub terminal_copy_on_select: Option<bool>,
    /// Terminal palette source. Falls back to the theme without a configuration file.
    pub terminal_colors: TerminalColorSource,
    #[serde(default)]
    pub include_prereleases: bool,
    pub appearance: AppearanceSettings,
}

impl Settings {
    pub fn load(dir: &Path) -> io::Result<Self> {
        match fs::read_to_string(dir.join("settings.toml")) {
            Ok(text) => toml::from_str::<Self>(&text)
                .map(|mut settings| {
                    settings.files = settings.files.clamped();
                    settings
                })
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(err),
        }
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        Self::load(dir)?;
        let mut normalized = self.clone();
        normalized.files = normalized.files.clamped();
        let text = toml::to_string_pretty(&normalized).map_err(io::Error::other)?;
        crate::config::save_private(dir, "settings.toml", &text)
    }

    pub(crate) fn import_defaults(&mut self, legacy: Self) {
        fn fill<T: PartialEq>(value: &mut T, legacy: T, default: T) {
            if *value == default {
                *value = legacy;
            }
        }

        let default = Self::default();
        fill(&mut self.editor, legacy.editor, default.editor);
        fill(
            &mut self.external_terminal,
            legacy.external_terminal,
            default.external_terminal,
        );
        fill(
            &mut self.terminal_config,
            legacy.terminal_config,
            default.terminal_config,
        );
        fill(
            &mut self.agent_socket,
            legacy.agent_socket,
            default.agent_socket,
        );
        fill(
            &mut self.terminal_font_size,
            legacy.terminal_font_size,
            default.terminal_font_size,
        );
        fill(
            &mut self.terminal_copy_on_select,
            legacy.terminal_copy_on_select,
            default.terminal_copy_on_select,
        );
        fill(
            &mut self.terminal_colors,
            legacy.terminal_colors,
            default.terminal_colors,
        );
        let (current, legacy, default) =
            (&mut self.appearance, legacy.appearance, default.appearance);
        fill(&mut current.scheme, legacy.scheme, default.scheme);
        fill(
            &mut current.light_theme,
            legacy.light_theme,
            default.light_theme,
        );
        fill(
            &mut current.dark_theme,
            legacy.dark_theme,
            default.dark_theme,
        );
        fill(
            &mut current.glass.enabled,
            legacy.glass.enabled,
            default.glass.enabled,
        );
        fill(
            &mut current.glass.chrome,
            legacy.glass.chrome,
            default.glass.chrome,
        );
        fill(
            &mut current.glass.content,
            legacy.glass.content,
            default.glass.content,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_defaults_backwards_compatibility_roundtrip_and_clamping() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("settings.toml"), "terminal_font_size = 14").unwrap();
        let mut settings = Settings::load(dir.path()).unwrap();
        assert_eq!(settings.files, FilesSettings::default());
        settings.files.split_ratio = 0.7;
        settings.files.left.widths.size = 100.;
        settings.files.left.sort = FileSort {
            column: SortColumn::Size,
            descending: true,
        };
        settings.files.right.widths.modified = 170.;
        settings.files.right.sort.column = SortColumn::Permissions;
        settings.files.right.widths.owner = 140.;
        settings.save(dir.path()).unwrap();
        assert!(
            fs::read_to_string(dir.path().join("settings.toml"))
                .unwrap()
                .contains("owner = 140")
        );
        assert_eq!(Settings::load(dir.path()).unwrap(), settings);
        for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -10., 0., 1000.] {
            settings.files.split_ratio = value;
            settings.files.left.widths = ColumnWidths {
                size: value,
                modified: value,
                permissions: value,
                owner: value,
            };
            settings.files.right.widths = settings.files.left.widths;
            settings.save(dir.path()).unwrap();
            let actual = Settings::load(dir.path()).unwrap().files;
            assert!((0.15..=0.85).contains(&actual.split_ratio));
            assert!((48. ..=240.).contains(&actual.left.widths.size));
            assert!((80. ..=300.).contains(&actual.left.widths.modified));
            assert!((72. ..=240.).contains(&actual.left.widths.permissions));
            assert!((64. ..=240.).contains(&actual.left.widths.owner));
            assert_eq!(actual.left.widths, actual.right.widths);
        }
        fs::write(
            dir.path().join("settings.toml"),
            "[files]\nsplit_ratio = -2\n[files.left.widths]\nsize = 9999",
        )
        .unwrap();
        let actual = Settings::load(dir.path()).unwrap().files;
        assert_eq!(actual.split_ratio, 0.15);
        assert_eq!(actual.left.widths.size, 240.);
        assert_eq!(actual.left.widths.modified, 122.);
        assert_eq!(
            actual.left.widths.owner, 128.,
            "older settings lack the key"
        );
        for width in [0., 200., 400., 600., 1200.] {
            let ratio = actual.effective_ratio(width);
            assert!((0. ..=1.).contains(&ratio));
            if width >= 400. {
                assert!(ratio * width >= 200.);
                assert!((1. - ratio) * width >= 200.);
            } else {
                assert_eq!(ratio, 0.5);
            }
        }
        for column in [
            SortColumn::Name,
            SortColumn::Size,
            SortColumn::Modified,
            SortColumn::Permissions,
            SortColumn::Owner,
        ] {
            for descending in [false, true] {
                settings.files = FilesSettings::default();
                settings.files.right.sort = FileSort { column, descending };
                settings.save(dir.path()).unwrap();
                assert_eq!(Settings::load(dir.path()).unwrap(), settings);
            }
        }
    }

    #[test]
    fn prereleases_default_to_off_and_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("settings.toml"),
            "terminal_colors = 'kitty'",
        )
        .unwrap();
        let mut settings = Settings::load(dir.path()).unwrap();
        assert!(!settings.include_prereleases);
        for enabled in [true, false] {
            settings.include_prereleases = enabled;
            settings.save(dir.path()).unwrap();
            assert_eq!(
                Settings::load(dir.path()).unwrap().include_prereleases,
                enabled
            );
        }
    }

    #[test]
    fn editor_and_appearance_survive_separate_saves() {
        use crate::appearance::Scheme;

        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        fs::write(
            dir.join("settings.toml"),
            "editor = '/Applications/First.app'",
        )
        .unwrap();
        let mut settings = Settings::load(dir).unwrap();
        assert_eq!(settings.appearance, AppearanceSettings::default());
        settings.appearance.scheme = Scheme::Dark;
        settings.appearance.light_theme = "oceano".into();
        settings.appearance.dark_theme = "bosque".into();
        settings.appearance.glass.enabled = true;
        settings.agent_socket = Some("/tmp/agente-global.sock".into());
        settings.terminal_font_size = Some(13.);
        settings.terminal_copy_on_select = Some(true);
        settings.save(dir).unwrap();
        let mut settings = Settings::load(dir).unwrap();
        assert_eq!(settings.editor, Some("/Applications/First.app".into()));
        let appearance = settings.appearance.clone();
        assert_eq!(
            settings.agent_socket,
            Some(PathBuf::from("/tmp/agente-global.sock"))
        );
        assert_eq!(settings.terminal_font_size, Some(13.));
        assert_eq!(settings.terminal_copy_on_select, Some(true));
        settings.editor = Some("/Applications/Second.app".into());
        settings.save(dir).unwrap();
        let settings = Settings::load(dir).unwrap();
        assert_eq!(settings.appearance, appearance);
        assert_eq!(settings.editor, Some("/Applications/Second.app".into()));
        assert_eq!(
            settings.agent_socket,
            Some(PathBuf::from("/tmp/agente-global.sock"))
        );
        assert_eq!(settings.terminal_font_size, Some(13.));
        assert_eq!(settings.terminal_copy_on_select, Some(true));
    }

    #[test]
    fn external_terminal_and_config_round_trip_with_legacy_color_alias() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.toml");
        let defaults = Settings::load(dir.path()).unwrap();
        assert_eq!(defaults.external_terminal, None);
        assert_eq!(defaults.terminal_config, TerminalConfigSource::Auto);
        fs::write(
            &file,
            "external_terminal = 'removed'\nterminal_config = 'unknown'\nterminal_colors = 'kitty'",
        )
        .unwrap();
        let mut settings = Settings::load(dir.path()).unwrap();
        assert_eq!(settings.external_terminal.as_deref(), Some("removed"));
        assert_eq!(settings.terminal_config, TerminalConfigSource::Auto);
        assert_eq!(settings.terminal_colors, TerminalColorSource::Imported);
        settings.external_terminal = Some("ghostty".into());
        settings.terminal_config = TerminalConfigSource::Alacritty;
        settings.save(dir.path()).unwrap();
        assert_eq!(Settings::load(dir.path()).unwrap(), settings);
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains("external_terminal = \"ghostty\""));
        assert!(text.contains("terminal_config = \"alacritty\""));
        assert!(text.contains("terminal_colors = \"imported\""));
        settings.external_terminal = None;
        settings.terminal_config = TerminalConfigSource::None;
        settings.save(dir.path()).unwrap();
        assert_eq!(Settings::load(dir.path()).unwrap(), settings);
        assert!(
            !fs::read_to_string(file)
                .unwrap()
                .contains("external_terminal")
        );
    }

    #[test]
    fn terminal_font_size_round_trips_and_defaults_to_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        assert!(Settings::load(path).unwrap().terminal_font_size.is_none());
        Settings {
            terminal_font_size: Some(20.),
            ..Settings::default()
        }
        .save(path)
        .unwrap();
        assert_eq!(Settings::load(path).unwrap().terminal_font_size, Some(20.));
    }

    #[test]
    fn terminal_colors_round_trip_as_lowercase() {
        let dir = tempfile::tempdir().unwrap();
        for (terminal_colors, value) in [
            (TerminalColorSource::Theme, "theme"),
            (TerminalColorSource::Imported, "imported"),
        ] {
            Settings {
                terminal_colors,
                ..Settings::default()
            }
            .save(dir.path())
            .unwrap();
            assert_eq!(
                Settings::load(dir.path()).unwrap().terminal_colors,
                terminal_colors
            );
            let text = fs::read_to_string(dir.path().join("settings.toml")).unwrap();
            assert!(text.contains(&format!("terminal_colors = \"{value}\"")));
        }
    }

    #[test]
    fn older_settings_default_to_theme_terminal_colors() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("settings.toml"), "terminal_font_size = 14").unwrap();
        assert_eq!(
            Settings::load(dir.path()).unwrap().terminal_colors,
            TerminalColorSource::Theme
        );
    }

    #[test]
    fn older_builtin_theme_ids_and_new_fields_load_with_current_defaults() {
        let dir = tempfile::tempdir().unwrap();
        for appearance in [
            "theme = 'vscp'",
            "theme = 'vscp'\nlight_theme = 'vscp'",
            "light_theme = 'vscp'\ndark_theme = 'vscp'",
        ] {
            fs::write(
                dir.path().join("settings.toml"),
                format!("obsolete_field = 7\n[appearance]\n{appearance}\nobsolete = true\n"),
            )
            .unwrap();
            assert_eq!(Settings::load(dir.path()).unwrap(), Settings::default());
        }
    }

    #[test]
    fn agent_socket_round_trips_and_defaults_to_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        assert!(Settings::load(path).unwrap().agent_socket.is_none());
        Settings {
            agent_socket: Some("/tmp/bitwarden.sock".into()),
            ..Settings::default()
        }
        .save(path)
        .unwrap();
        assert_eq!(
            Settings::load(path).unwrap().agent_socket,
            Some(PathBuf::from("/tmp/bitwarden.sock"))
        );
        Settings::default().save(path).unwrap();
        assert!(Settings::load(path).unwrap().agent_socket.is_none());
    }

    #[test]
    fn saves_and_resets_editor_in_a_private_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        assert!(Settings::load(path).unwrap().editor.is_none());
        let editor = PathBuf::from("/Applications/Visual Studio Code.app");
        Settings {
            editor: Some(editor.clone()),
            ..Settings::default()
        }
        .save(path)
        .unwrap();
        assert_eq!(Settings::load(path).unwrap().editor, Some(editor));
        #[cfg(unix)]
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(
                &fs::metadata(path.join("settings.toml"))
                    .unwrap()
                    .permissions()
            ) & 0o777,
            0o600
        );
        Settings::default().save(path).unwrap();
        assert!(Settings::load(path).unwrap().editor.is_none());
    }

    #[test]
    fn legacy_theme_selects_both_variants() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("settings.toml"),
            "[appearance]\ntheme = 'oceano'\n",
        )
        .unwrap();
        let settings = Settings::load(dir.path()).unwrap();
        assert_eq!(settings.appearance.light_theme, "oceano");
        assert_eq!(settings.appearance.dark_theme, "oceano");
    }

    #[test]
    fn distinct_themes_round_trip_without_the_legacy_key() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = Settings::default();
        settings.appearance.light_theme = "oceano".into();
        settings.appearance.dark_theme = "frambuesa".into();
        settings.save(dir.path()).unwrap();
        let stored = Settings::load(dir.path()).unwrap();
        assert_eq!(stored.appearance, settings.appearance);
        let text = fs::read_to_string(dir.path().join("settings.toml")).unwrap();
        let stored: toml::Table = toml::from_str(&text).unwrap();
        assert!(stored["appearance"].get("theme").is_none());
    }

    #[test]
    fn missing_theme_ids_fall_back_to_vela() {
        for (text, light, dark) in [
            ("[appearance]\nscheme = 'light'", "vela", "vela"),
            ("[appearance]\nlight_theme = 'oceano'", "oceano", "vela"),
            (
                "[appearance]\ndark_theme = 'frambuesa'",
                "vela",
                "frambuesa",
            ),
        ] {
            let settings: Settings = toml::from_str(text).unwrap();
            assert_eq!(settings.appearance.light_theme, light);
            assert_eq!(settings.appearance.dark_theme, dark);
        }
    }
}
