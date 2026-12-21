//! Vela's theme tokens as Rune colours, the appearance settings that choose
//! them, and the type scale. Mirrors `crates/vela-app/src/{theme,appearance}.rs`.

use std::path::Path;

use rune::{Color, TextStyle};
use vela_core::{
    appearance::{
        AppearanceSettings, Colors, Glass, Scheme, TerminalColors, ThemeDef, builtin_themes,
        load_user_themes,
    },
    settings::Settings,
};

use crate::{components::slider, dev};

/// The colour tokens every view paints with, resolved from a vela-core theme.
#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub dark: bool,
    pub background: Color,
    pub sidebar: Color,
    pub panel: Color,
    pub text: Color,
    pub secondary_text: Color,
    pub border: Color,
    pub selection: Color,
    pub accent: Color,
    pub control_border: Color,
    pub hover: Color,
    pub primary: Color,
    pub primary_text: Color,
    pub primary_hover: Color,
    pub overlay: Color,
    pub raised: Color,
    pub text_selection: Color,
    pub success: Color,
    pub warning: Color,
    pub warning_bg: Color,
    pub danger: Color,
    pub danger_bg: Color,
    pub terminal: TerminalColors,
    /// Frosted glass is on and the platform allows transparency.
    pub glassy: bool,
    chrome_opacity: f32,
    content_opacity: f32,
}

pub fn color(rgba: u32) -> Color {
    Color::srgba(rgba)
}

impl Theme {
    pub fn from_colors(colors: &Colors, dark: bool) -> Self {
        Self {
            dark,
            background: color(colors.background),
            sidebar: color(colors.sidebar),
            panel: color(colors.panel),
            text: color(colors.text),
            secondary_text: color(colors.secondary_text),
            border: color(colors.border),
            selection: color(colors.selection),
            accent: color(colors.accent),
            control_border: color(colors.control_border),
            hover: color(colors.hover),
            primary: color(colors.primary),
            primary_text: color(colors.primary_text),
            primary_hover: color(colors.primary_hover),
            overlay: color(colors.overlay),
            raised: color(colors.raised),
            text_selection: color(colors.text_selection),
            success: color(colors.success),
            warning: color(colors.warning),
            warning_bg: color(colors.warning_bg),
            danger: color(colors.danger),
            danger_bg: color(colors.danger_bg),
            terminal: colors.terminal,
            glassy: false,
            chrome_opacity: 1.,
            content_opacity: 1.,
        }
    }

    pub fn with_glass(mut self, glass: Glass) -> Self {
        if glass.enabled {
            self.glassy = true;
            self.chrome_opacity = f32::from(glass.chrome) / 100.;
            self.content_opacity = f32::from(glass.content) / 100.;
        }
        self
    }

    /// A chrome surface (sidebar, headers) at the glass chrome opacity.
    pub fn chrome(self, c: Color) -> Color {
        c.alpha(c.a * self.chrome_opacity)
    }

    /// A content surface at the glass content opacity.
    pub fn content(self, c: Color) -> Color {
        c.alpha(c.a * self.content_opacity)
    }

    /// `c` at `opacity` times its own alpha, like GPUI's `Rgba::opacity`.
    pub fn fade(c: Color, opacity: f32) -> Color {
        c.alpha(c.a * opacity)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Variant {
    Light,
    Dark,
}

impl Variant {
    pub fn colors(self, theme: &ThemeDef) -> &Colors {
        match self {
            Self::Light => &theme.light,
            Self::Dark => &theme.dark,
        }
    }
}

/// The appearance settings, the installed themes and the development and
/// accessibility overrides, as GPUI's `Appearance` global.
pub struct Appearance {
    pub settings: AppearanceSettings,
    pub themes: Vec<ThemeDef>,
    pub errors: Vec<String>,
    /// The open theme editor's draft and the side it edits, painted in place
    /// of the selected themes.
    pub preview: Option<(ThemeDef, Variant)>,
    /// Glass while its sliders move, before settings.toml is saved.
    pub glass_preview: Option<Glass>,
    pub reduce_transparency: Option<bool>,
    pub dev_glass: Option<Glass>,
    pub dev_dark: Option<bool>,
    dev_themes: Option<(String, String)>,
    builtin_count: usize,
}

impl Default for Appearance {
    fn default() -> Self {
        let themes = builtin_themes();
        Self {
            settings: AppearanceSettings::default(),
            builtin_count: themes.len(),
            themes,
            errors: Vec::new(),
            preview: None,
            glass_preview: None,
            reduce_transparency: dev::reduce_transparency(),
            dev_glass: dev::glass(),
            dev_dark: dev::appearance(),
            dev_themes: dev::theme_ids(),
        }
    }
}

impl Appearance {
    /// Reads settings.toml and the user themes from `dir`.
    pub fn load(dir: Option<&Path>) -> (Self, Settings, Option<String>) {
        let mut appearance = Self::default();
        let Some(dir) = dir else {
            return (appearance, Settings::default(), None);
        };
        let (settings, error) = match Settings::load(dir) {
            Ok(settings) => (settings, None),
            Err(error) => (
                Settings::default(),
                Some(format!("Couldn't read settings.toml: {error}")),
            ),
        };
        let (users, errors) = load_user_themes(dir);
        appearance.settings = settings.appearance.clone();
        appearance.replace_users(users, errors);
        (appearance, settings, error)
    }

    pub fn replace_users(&mut self, themes: Vec<ThemeDef>, errors: Vec<String>) {
        self.themes.truncate(self.builtin_count);
        self.themes.extend(themes);
        self.errors = errors;
    }

    pub fn selected(&self, variant: Variant) -> &ThemeDef {
        let id = match (variant, &self.dev_themes) {
            (Variant::Light, Some((light, _))) => light,
            (Variant::Dark, Some((_, dark))) => dark,
            (Variant::Light, None) => &self.settings.light_theme,
            (Variant::Dark, None) => &self.settings.dark_theme,
        };
        self.themes
            .iter()
            .find(|theme| theme.id == *id)
            .unwrap_or(&self.themes[0])
    }

    pub fn variant(&self, system_dark: bool) -> Variant {
        match self.settings.scheme {
            Scheme::Light => Variant::Light,
            Scheme::Dark => Variant::Dark,
            Scheme::System => {
                if self.dev_dark.unwrap_or(system_dark) {
                    Variant::Dark
                } else {
                    Variant::Light
                }
            }
        }
    }

    pub fn glass(&self) -> Glass {
        let mut glass = self
            .glass_preview
            .or(self.dev_glass)
            .unwrap_or(self.settings.glass);
        glass.chrome = glass.chrome.clamp(slider::MIN, slider::MAX);
        glass.content = glass.content.clamp(slider::MIN, slider::MAX);
        glass
    }

    /// Whether Reduce Transparency keeps the window opaque.
    pub fn reduced(&self, system_reduced: bool) -> bool {
        self.reduce_transparency.unwrap_or(system_reduced)
    }

    /// The light or dark chrome the platform should draw, or `None` to follow
    /// the system, as GPUI's `update_native_appearance`.
    pub fn native(&self) -> Option<Variant> {
        self.preview
            .as_ref()
            .map(|(_, variant)| *variant)
            .or(match self.settings.scheme {
                Scheme::System => None,
                Scheme::Light => Some(Variant::Light),
                Scheme::Dark => Some(Variant::Dark),
            })
            .or(self
                .dev_dark
                .map(|dark| if dark { Variant::Dark } else { Variant::Light }))
    }

    /// Whether the window is transparent: glass is on and transparency is allowed.
    pub fn transparent(&self, system_reduced: bool) -> bool {
        self.glass().enabled && !self.reduced(system_reduced)
    }

    pub fn current(&self, system_dark: bool, system_reduced: bool) -> Theme {
        let mut glass = self.glass();
        glass.enabled = self.transparent(system_reduced);
        let variant = self.variant(system_dark);
        let (colors, variant) = match &self.preview {
            Some((draft, variant)) => (variant.colors(draft), *variant),
            None => (variant.colors(self.selected(variant)), variant),
        };
        Theme::from_colors(colors, variant == Variant::Dark).with_glass(glass)
    }
}

/// The UI font GPUI resolves `.SystemUIFont` to on each platform.
pub const UI_FAMILY: &str = if cfg!(target_os = "macos") {
    "system-ui"
} else if cfg!(windows) {
    "Segoe UI"
} else {
    "IBM Plex Sans"
};

/// GPUI's type scale: 13 px body on an 18 px line, 12 px metadata and 16 px
/// dialog titles, regular (400) or medium (500).
pub mod type_ {
    use super::TextStyle;

    pub const LINE: f32 = 18.;
    pub const BODY: TextStyle = TextStyle::new(13., 400.).lh(LINE);
    pub const BODY_MEDIUM: TextStyle = TextStyle::new(13., 500.).lh(LINE);
    pub const META: TextStyle = TextStyle::new(12., 400.).lh(LINE);
    pub const META_MEDIUM: TextStyle = TextStyle::new(12., 500.).lh(LINE);
    pub const HEADING: TextStyle = TextStyle::new(18., 500.).lh(LINE);
    pub const TITLE: TextStyle = TextStyle::new(16., 500.).lh(LINE);
    /// The monospace slot, set to `monospace()` at startup.
    pub const MONO_META: TextStyle = TextStyle::new(12., 400.).lh(LINE).mono();
}

/// Compares font family names case-insensitively, ignoring spaces and hyphens.
pub fn family_key_eq(left: &str, right: &str) -> bool {
    vela_terminal::hooks::family_key_eq(left, right)
}

/// The monospace family GPUI uses: Menlo on macOS, Consolas on Windows and
/// fontconfig's monospace match elsewhere.
pub fn monospace() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "Menlo"
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_variant_uses_its_selected_theme() {
        let mut appearance = Appearance {
            dev_themes: None,
            dev_dark: None,
            ..Appearance::default()
        };
        appearance.settings = AppearanceSettings {
            light_theme: "oceano".into(),
            dark_theme: "frambuesa".into(),
            ..Default::default()
        };
        let find = |id: &str| {
            appearance
                .themes
                .iter()
                .find(|theme| theme.id == id)
                .unwrap()
                .clone()
        };
        let (light, dark) = (find("oceano"), find("frambuesa"));
        let theme = appearance.current(false, false);
        assert_eq!(theme.background, color(light.light.background));
        assert!(!theme.dark);
        let theme = appearance.current(true, false);
        assert_eq!(theme.background, color(dark.dark.background));
        assert_eq!(theme.terminal, dark.dark.terminal);

        appearance.settings.light_theme = "missing".into();
        assert_eq!(
            appearance.current(false, false).background,
            color(appearance.themes[0].light.background)
        );
    }

    #[test]
    fn scheme_overrides_the_system_and_glass_needs_transparency() {
        let mut appearance = Appearance {
            dev_dark: None,
            reduce_transparency: None,
            dev_glass: None,
            ..Appearance::default()
        };
        appearance.settings.scheme = Scheme::Dark;
        assert_eq!(appearance.variant(false), Variant::Dark);
        appearance.settings.scheme = Scheme::System;
        assert_eq!(appearance.variant(false), Variant::Light);

        appearance.settings.glass = Glass {
            enabled: true,
            chrome: 10,
            content: 200,
        };
        let glass = appearance.glass();
        assert_eq!((glass.chrome, glass.content), (30, 100));
        assert!(appearance.current(false, false).glassy);
        assert!(!appearance.current(false, true).glassy);
        let theme = appearance.current(false, false);
        assert!((theme.chrome(theme.sidebar).a - 0.3).abs() < 1e-6);
    }
}
