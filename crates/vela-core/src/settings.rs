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

/// How the sidebar shows each server.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ServerListStyle {
    /// One line: icon and name.
    Compact,
    /// Two lines: icon and name, then status and `user@host`.
    #[default]
    #[serde(other)]
    Detailed,
}

/// When a server's header shows its MCP access.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum McpHeader {
    Always,
    Never,
    /// Only when the server has a usable permission profile.
    #[default]
    #[serde(other)]
    Active,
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
    /// The dock's height under the files.
    pub dock_height: f32,
    pub left: FilePaneSettings,
    pub right: FilePaneSettings,
}

impl Default for FilesSettings {
    fn default() -> Self {
        Self {
            split_ratio: 0.5,
            dock_height: Self::DOCK_HEIGHT,
            left: FilePaneSettings::default(),
            right: FilePaneSettings::default(),
        }
    }
}

impl FilesSettings {
    pub const DOCK_HEIGHT: f32 = 236.;
    pub const DOCK_MIN: f32 = 96.;

    pub fn clamped(mut self) -> Self {
        self.split_ratio = bounded(self.split_ratio, 0.5, 0.15, 0.85);
        self.dock_height = bounded(self.dock_height, Self::DOCK_HEIGHT, Self::DOCK_MIN, 4000.);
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
    pub server_list: ServerListStyle,
    pub mcp_header: McpHeader,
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
    fn every_setting_is_saved_beside_the_others_and_can_be_reset() {
        use crate::appearance::Scheme;

        type Change = fn(&mut Settings);
        let changes: [(&str, &str, Change); 16] = [
            ("server list", "server_list = \"compact\"", |settings| {
                settings.server_list = ServerListStyle::Compact;
            }),
            ("MCP in the header", "mcp_header = \"never\"", |settings| {
                settings.mcp_header = McpHeader::Never;
            }),
            ("prereleases", "include_prereleases = true", |settings| {
                settings.include_prereleases = true;
            }),
            (
                "editor",
                "editor = \"/Applications/Code.app\"",
                |settings| {
                    settings.editor = Some("/Applications/Code.app".into());
                },
            ),
            (
                "agent socket",
                "agent_socket = \"/tmp/agent.sock\"",
                |settings| settings.agent_socket = Some("/tmp/agent.sock".into()),
            ),
            (
                "external terminal",
                "external_terminal = \"ghostty\"",
                |settings| settings.external_terminal = Some("ghostty".into()),
            ),
            (
                "terminal configuration",
                "terminal_config = \"alacritty\"",
                |settings| settings.terminal_config = TerminalConfigSource::Alacritty,
            ),
            (
                "no terminal configuration",
                "terminal_config = \"none\"",
                |settings| settings.terminal_config = TerminalConfigSource::None,
            ),
            (
                "terminal colors",
                "terminal_colors = \"imported\"",
                |settings| settings.terminal_colors = TerminalColorSource::Imported,
            ),
            ("font size", "terminal_font_size = 20.0", |settings| {
                settings.terminal_font_size = Some(20.);
            }),
            (
                "copy on select",
                "terminal_copy_on_select = true",
                |settings| settings.terminal_copy_on_select = Some(true),
            ),
            (
                "copy on select off",
                "terminal_copy_on_select = false",
                |settings| settings.terminal_copy_on_select = Some(false),
            ),
            ("scheme", "scheme = \"dark\"", |settings| {
                settings.appearance.scheme = Scheme::Dark;
            }),
            ("light theme", "light_theme = \"oceano\"", |settings| {
                settings.appearance.light_theme = "oceano".into();
            }),
            ("dark theme", "dark_theme = \"frambuesa\"", |settings| {
                settings.appearance.dark_theme = "frambuesa".into();
            }),
            ("glass", "enabled = true", |settings| {
                settings.appearance.glass.enabled = true;
            }),
        ];
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let file = dir.join("settings.toml");
        let mut all = Settings::load(dir).unwrap();
        assert_eq!(all, Settings::default());
        for (label, line, change) in changes {
            let mut settings = Settings::default();
            change(&mut settings);
            settings.save(dir).unwrap();
            let text = fs::read_to_string(&file).unwrap();
            assert!(text.lines().any(|found| found == line), "{label}: {text}");
            assert!(
                !text.lines().any(|line| line.starts_with("theme =")),
                "{label} wrote the legacy theme key"
            );
            assert_eq!(Settings::load(dir).unwrap(), settings, "{label}");

            // Saving one setting keeps what the earlier ones changed.
            change(&mut all);
            all.save(dir).unwrap();
            assert_eq!(Settings::load(dir).unwrap(), all, "with {label}");

            Settings::default().save(dir).unwrap();
            assert!(
                !fs::read_to_string(&file)
                    .unwrap()
                    .lines()
                    .any(|found| found == line),
                "{label} survived a reset"
            );
            assert_eq!(Settings::load(dir).unwrap(), Settings::default(), "{label}");
        }
        #[cfg(unix)]
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&file).unwrap().permissions())
                & 0o777,
            0o600
        );
    }

    #[test]
    fn older_files_and_values_load_with_the_current_defaults() {
        type Change = fn(&mut Settings);
        let cases: [(&str, &str, Change); 12] = [
            (
                "unknown interface choices",
                "server_list = 'grid'\nmcp_header = 'sometimes'\nterminal_font_size = 14",
                |settings| settings.terminal_font_size = Some(14.),
            ),
            (
                "before terminal colors and prereleases",
                "terminal_font_size = 14",
                |settings| settings.terminal_font_size = Some(14.),
            ),
            (
                "the kitty alias of imported colors",
                "terminal_colors = 'kitty'",
                |settings| settings.terminal_colors = TerminalColorSource::Imported,
            ),
            (
                "an unknown terminal configuration",
                "external_terminal = 'removed'\nterminal_config = 'unknown'",
                |settings| settings.external_terminal = Some("removed".into()),
            ),
            (
                "one legacy theme for both variants",
                "[appearance]\ntheme = 'oceano'",
                |settings| {
                    settings.appearance.light_theme = "oceano".into();
                    settings.appearance.dark_theme = "oceano".into();
                },
            ),
            (
                "no theme ids",
                "[appearance]\nscheme = 'light'",
                |settings| {
                    settings.appearance.scheme = crate::appearance::Scheme::Light;
                    settings.appearance.light_theme = "vela".into();
                    settings.appearance.dark_theme = "vela".into();
                },
            ),
            (
                "only a light theme",
                "[appearance]\nlight_theme = 'oceano'",
                |settings| {
                    settings.appearance.light_theme = "oceano".into();
                    settings.appearance.dark_theme = "vela".into();
                },
            ),
            (
                "only a dark theme",
                "[appearance]\ndark_theme = 'frambuesa'",
                |settings| {
                    settings.appearance.light_theme = "vela".into();
                    settings.appearance.dark_theme = "frambuesa".into();
                },
            ),
            (
                "the vscp theme and obsolete fields",
                "obsolete_field = 7\n[appearance]\ntheme = 'vscp'\nobsolete = true",
                |_| {},
            ),
            (
                "the vscp theme beside a light one",
                "[appearance]\ntheme = 'vscp'\nlight_theme = 'vscp'",
                |_| {},
            ),
            (
                "the vscp theme in both variants",
                "[appearance]\nlight_theme = 'vscp'\ndark_theme = 'vscp'",
                |_| {},
            ),
            ("an empty file", "", |_| {}),
        ];
        let dir = tempfile::tempdir().unwrap();
        for (label, text, change) in cases {
            fs::write(dir.path().join("settings.toml"), text).unwrap();
            let mut expected = Settings::default();
            change(&mut expected);
            assert_eq!(Settings::load(dir.path()).unwrap(), expected, "{label}");
        }
    }

    #[test]
    fn a_save_does_not_replace_a_file_that_cannot_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.toml");
        fs::write(&file, "editor = [").unwrap();
        let error = Settings::default().save(dir.path()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(fs::read_to_string(&file).unwrap(), "editor = [");
    }
}
