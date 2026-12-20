//! Vela's theme tokens as Rune colours, plus the two font helpers the
//! included terminal engine files call as `crate::theme::*`.

use std::path::Path;

use rune::Color;
use vela_core::appearance::{
    Colors, Scheme, TerminalColors, VELA_DARK, VELA_LIGHT, builtin_themes, load_user_themes,
};
use vela_core::settings::Settings;

/// The tokens the spike's views paint with, resolved from vela-core.
#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub dark: bool,
    pub background: Color,
    pub sidebar: Color,
    pub panel: Color,
    pub raised: Color,
    pub text: Color,
    pub secondary_text: Color,
    pub border: Color,
    pub control_border: Color,
    pub hover: Color,
    pub selection: Color,
    pub accent: Color,
    pub primary: Color,
    pub primary_text: Color,
    pub terminal: TerminalColors,
}

fn color(rgba: u32) -> Color {
    Color::srgba(rgba)
}

impl Theme {
    pub fn from_colors(colors: &Colors, dark: bool) -> Self {
        Self {
            dark,
            background: color(colors.background),
            sidebar: color(colors.sidebar),
            panel: color(colors.panel),
            raised: color(colors.raised),
            text: color(colors.text),
            secondary_text: color(colors.secondary_text),
            border: color(colors.border),
            control_border: color(colors.control_border),
            hover: color(colors.hover),
            selection: color(colors.selection),
            accent: color(colors.accent),
            primary: color(colors.primary),
            primary_text: color(colors.primary_text),
            terminal: colors.terminal,
        }
    }

    pub fn builtin(dark: bool) -> Self {
        Self::from_colors(if dark { &VELA_DARK } else { &VELA_LIGHT }, dark)
    }
}

/// Light and dark themes chosen in settings.toml (built-in or user themes),
/// and the colour scheme override.
#[derive(Clone, Copy, Debug)]
pub struct Themes {
    pub light: Theme,
    pub dark: Theme,
    pub scheme: Scheme,
}

impl Themes {
    pub fn load(config: &Path, settings: &Settings) -> Self {
        let (users, _) = load_user_themes(config);
        let all = builtin_themes()
            .into_iter()
            .chain(users)
            .collect::<Vec<_>>();
        let find = |id: &str| all.iter().find(|theme| theme.id == id);
        let appearance = &settings.appearance;
        Self {
            light: find(&appearance.light_theme).map_or(Theme::builtin(false), |t| {
                Theme::from_colors(&t.light, false)
            }),
            dark: find(&appearance.dark_theme)
                .map_or(Theme::builtin(true), |t| Theme::from_colors(&t.dark, true)),
            scheme: appearance.scheme,
        }
    }

    pub fn pick(&self, system_dark: bool) -> Theme {
        let dark = match self.scheme {
            Scheme::System => system_dark,
            Scheme::Light => false,
            Scheme::Dark => true,
        };
        if dark { self.dark } else { self.light }
    }
}

impl Default for Themes {
    fn default() -> Self {
        Self {
            light: Theme::builtin(false),
            dark: Theme::builtin(true),
            scheme: Scheme::System,
        }
    }
}

// copied from crates/vela-app/src/theme.rs (`family_key_eq`, `monospace`), unchanged.

/// Compares font family names case-insensitively, ignoring spaces and hyphens.
pub(crate) fn family_key_eq(left: &str, right: &str) -> bool {
    fn normalized(value: &str) -> impl Iterator<Item = u8> + '_ {
        value
            .bytes()
            .filter(|byte| !byte.is_ascii_whitespace() && *byte != b'-')
            .map(|byte| byte.to_ascii_lowercase())
    }
    normalized(left).eq(normalized(right))
}

pub fn monospace() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "Menlo"
    }
    // Consolas ships with every supported Windows; there is no fontconfig.
    #[cfg(windows)]
    {
        "Consolas"
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        use std::sync::OnceLock;
        static FAMILY: OnceLock<String> = OnceLock::new();
        FAMILY.get_or_init(|| {
            let matched = std::process::Command::new("fc-match")
                .args(["-f", "%{family[0]}", "monospace:spacing=100"])
                .output()
                .ok()
                .filter(|output| output.status.success())
                .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
                .filter(|family| {
                    !family.is_empty() && !family.to_ascii_lowercase().contains("cjk")
                });
            if let Some(family) = matched {
                return family;
            }
            let installed = std::process::Command::new("fc-list")
                .args([":spacing=mono", "family"])
                .output()
                .ok()
                .filter(|output| output.status.success())
                .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
                .unwrap_or_default();
            const CANDIDATES: [&str; 10] = [
                "JetBrainsMono Nerd Font",
                "JetBrains Mono",
                "CaskaydiaCove Nerd Font Mono",
                "Cascadia Mono",
                "FiraCode Nerd Font",
                "Fira Code",
                "Hack",
                "DejaVu Sans Mono",
                "Noto Sans Mono",
                "Liberation Mono",
            ];
            CANDIDATES
                .iter()
                .copied()
                .find(|family| {
                    installed
                        .lines()
                        .any(|line| line.split(',').any(|name| family_key_eq(name, family)))
                })
                .unwrap_or("DejaVu Sans Mono")
                .to_owned()
        })
    }
}
