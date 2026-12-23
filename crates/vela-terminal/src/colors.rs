use alacritty_terminal::{
    term::color::Colors,
    vte::ansi::{Color, NamedColor, Rgb},
};
use vela_core::{
    appearance::{ANSI_DARK, ANSI_LIGHT, TerminalColors, contrast},
    settings::TerminalColorSource,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub foreground: u32,
    pub background: u32,
    pub cursor: Option<u32>,
    pub cursor_text: Option<u32>,
    pub selection_foreground: Option<u32>,
    pub selection_background: Option<u32>,
    pub ansi: [u32; 16],
}

pub fn effective_source(source: TerminalColorSource, config_found: bool) -> TerminalColorSource {
    if config_found {
        source
    } else {
        TerminalColorSource::Theme
    }
}

pub fn terminal_palette(
    source: TerminalColorSource,
    config_found: bool,
    imported_palette: Palette,
    theme_colors: TerminalColors,
) -> Palette {
    match effective_source(source, config_found) {
        TerminalColorSource::Theme => imported_palette.with_theme(theme_colors),
        TerminalColorSource::Imported => imported_palette,
    }
}

impl Default for Palette {
    fn default() -> Self {
        // https://github.com/kovidgoyal/kitty/blob/master/kitty/options/definition.py
        Self {
            foreground: 0xdddddd,
            background: 0x000000,
            cursor: Some(0xcccccc),
            cursor_text: Some(0x111111),
            selection_foreground: Some(0x000000),
            selection_background: Some(0xfffacd),
            ansi: [
                0x000000, 0xcc0403, 0x19cb00, 0xcecb00, 0x0d73cc, 0xcb1ed1, 0x0dcdcd, 0xdddddd,
                0x767676, 0xf2201f, 0x23fd00, 0xfffd00, 0x1a8fff, 0xfd28ff, 0x14ffff, 0xffffff,
            ],
        }
    }
}

impl Palette {
    pub fn as_theme(self) -> vela_core::appearance::TerminalColors {
        let rgba = |color: u32| (color << 8) | 255;
        vela_core::appearance::TerminalColors {
            foreground: Some(rgba(self.foreground)),
            background: Some(rgba(self.background)),
            cursor: self.cursor.map(rgba),
            cursor_text: self.cursor_text.map(rgba),
            selection_foreground: self.selection_foreground.map(rgba),
            selection_background: self.selection_background.map(rgba),
            ansi: self.ansi.map(|color| Some(rgba(color))),
        }
    }

    pub fn with_theme(self, theme: vela_core::appearance::TerminalColors) -> Self {
        let rgb = |rgba: u32| rgba >> 8;
        Self {
            foreground: theme.foreground.map_or(self.foreground, rgb),
            background: theme.background.map_or(self.background, rgb),
            cursor: theme.cursor.map(rgb).or(self.cursor),
            cursor_text: theme.cursor_text.map(rgb).or(self.cursor_text),
            selection_foreground: theme
                .selection_foreground
                .map(rgb)
                .or(self.selection_foreground),
            selection_background: theme
                .selection_background
                .map(rgb)
                .or(self.selection_background),
            ansi: std::array::from_fn(|index| theme.ansi[index].map_or(self.ansi[index], rgb)),
        }
    }

    pub fn set(&mut self, key: &str, value: &str) {
        let color = parse_color(value);
        match key {
            "cursor" if value == "none" || color.is_some() => self.cursor = color,
            "cursor_text_color" if value == "background" || color.is_some() => {
                self.cursor_text = color
            }
            "selection_foreground" if value == "none" || color.is_some() => {
                self.selection_foreground = color
            }
            "selection_background" if value == "none" || color.is_some() => {
                self.selection_background = color
            }
            _ => {
                let Some(color) = color else { return };
                match key {
                    "foreground" => self.foreground = color,
                    "background" => self.background = color,
                    _ => {
                        if let Some(index) = key
                            .strip_prefix("color")
                            .and_then(|index| index.parse::<usize>().ok())
                            && let Some(entry) = self.ansi.get_mut(index)
                        {
                            *entry = color;
                        }
                    }
                }
            }
        }
    }

    /// `fg` as text on `bg`. One set of ANSI colours can't read both on the
    /// terminal's background and on each other: white is grey in a light
    /// theme, and programs write it on red. So Vela's own colours move towards
    /// the background or the text until they have 4.5:1. Imported colours, a
    /// theme's own set and the colours programs choose are drawn as they are,
    /// and so is text a program hides in its own background.
    pub fn legible(&self, fg: u32, bg: u32) -> u32 {
        let ratio = |ink: u32, bg: u32| contrast((ink << 8) | 255, (bg << 8) | 255);
        if !self.vela()
            || fg != self.foreground && !self.ansi.contains(&fg)
            || fg == bg
            || ratio(fg, bg) >= 4.5
        {
            return fg;
        }
        let ink = if ratio(self.background, bg) > ratio(self.foreground, bg) {
            self.background
        } else {
            self.foreground
        };
        (1..5)
            .map(|step| mix(fg, ink, step, 4))
            .find(|ink| ratio(*ink, bg) >= 4.5)
            .unwrap_or(ink)
    }

    /// Faint text: kitty's 40 % of the colour, or 60 % of Vela's own, since a
    /// light background washes out more of it.
    pub fn dim(&self, fg: u32, bg: u32) -> u32 {
        mix(fg, bg, if self.vela() { 2 } else { 3 }, 5)
    }

    /// Whether the ANSI colours are one of Vela's sets.
    fn vela(&self) -> bool {
        let ansi = self.ansi.map(|rgb| (rgb << 8) | 255);
        ansi == ANSI_LIGHT || ansi == ANSI_DARK
    }

    pub fn index(&self, index: usize, overrides: &Colors) -> u32 {
        let value = match index {
            0..=15 => self.ansi[index],
            16..=231 => {
                let index = (index - 16) as u32;
                let component = |n| if n == 0 { 0 } else { 55 + 40 * n };
                (component(index / 36) << 16)
                    | (component(index / 6 % 6) << 8)
                    | component(index % 6)
            }
            232..=255 => (8 + 10 * (index as u32 - 232)) * 0x010101,
            257 => self.background,
            258 => self.cursor.unwrap_or(self.foreground),
            _ => self.foreground,
        };
        if index < alacritty_terminal::term::color::COUNT {
            overrides[index].map_or(value, rgb_value)
        } else {
            value
        }
    }

    pub fn color(&self, color: Color, overrides: &Colors) -> u32 {
        match color {
            Color::Named(NamedColor::DimForeground) => self.index(256, overrides),
            Color::Named(NamedColor::BrightForeground) => self.index(256, overrides),
            Color::Named(name) => self.index(name as usize, overrides),
            Color::Indexed(index) => self.index(index as usize, overrides),
            Color::Spec(rgb) => rgb_value(rgb),
        }
    }
}

/// `a` with `part` of `whole` parts of `b`.
fn mix(a: u32, b: u32, part: u32, whole: u32) -> u32 {
    let channel = |shift: u32| {
        let of = |rgb: u32| (rgb >> shift) & 255;
        ((of(a) * (whole - part) + of(b) * part) / whole) << shift
    };
    channel(16) | channel(8) | channel(0)
}

fn rgb_value(rgb: Rgb) -> u32 {
    u32::from_be_bytes([0, rgb.r, rgb.g, rgb.b])
}

pub fn to_rgb(value: u32) -> Rgb {
    let [_, r, g, b] = value.to_be_bytes();
    Rgb { r, g, b }
}

fn parse_color(value: &str) -> Option<u32> {
    let hex = value.strip_prefix('#')?;
    let value = u32::from_str_radix(hex, 16).ok()?;
    match hex.len() {
        3 => {
            let r = ((value >> 8) & 15) * 17;
            let g = ((value >> 4) & 15) * 17;
            let b = (value & 15) * 17;
            Some((r << 16) | (g << 8) | b)
        }
        6 => Some(value),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_partial_theme_and_kitty_colors() {
        let mut palette = Palette::default();
        palette.set("background", "#123456");
        palette.set("color1", "#001122");
        palette.set("color2", "#334455");
        let mut theme = vela_core::appearance::TerminalColors {
            background: Some(0x9988_77ff),
            ..Default::default()
        };
        theme.ansi[1] = Some(0x6633_00ff);
        let result = palette.with_theme(theme);
        assert_eq!(result.background, 0x998877);
        assert_eq!(result.ansi[1], 0x663300);
        assert_eq!(result.ansi[2], 0x334455);
        assert_eq!(result.ansi[3], Palette::default().ansi[3]);
    }

    #[test]
    fn imported_palette_requires_a_configuration_file() {
        let kitty = Palette::default();
        let theme = TerminalColors {
            background: Some(0x9988_77ff),
            ..Default::default()
        };
        let merged = kitty.with_theme(theme);

        assert_eq!(
            terminal_palette(TerminalColorSource::Imported, true, kitty, theme),
            kitty
        );
        assert_eq!(
            terminal_palette(TerminalColorSource::Theme, true, kitty, theme),
            merged
        );
        assert_eq!(
            terminal_palette(TerminalColorSource::Imported, false, kitty, theme),
            merged
        );
        assert_eq!(
            terminal_palette(TerminalColorSource::Theme, false, kitty, theme),
            merged
        );
    }

    #[test]
    fn built_in_themes_read_on_their_background_and_on_ansi_backgrounds() {
        for theme in vela_core::appearance::builtin_themes() {
            for colors in [theme.light, theme.dark] {
                let palette = Palette::default().with_theme(colors.terminal_colors());
                let read = |fg, bg, at_least: f32| {
                    let ink = palette.legible(fg, bg);
                    let ratio = contrast((ink << 8) | 255, (bg << 8) | 255);
                    assert!(
                        ratio >= at_least,
                        "{} {fg:06x} on {bg:06x}: {ratio}",
                        theme.name
                    );
                };
                let text = std::iter::once(palette.foreground).chain(palette.ansi);
                for fg in text.clone() {
                    read(fg, palette.background, 4.5);
                    for bg in palette.ansi.into_iter().filter(|bg| *bg != fg) {
                        read(fg, bg, 4.);
                    }
                }
                // As they are, but for black in a dark theme.
                for fg in text.filter(|fg| *fg != 0x4d4d4d) {
                    assert_eq!(palette.legible(fg, palette.background), fg);
                }
                let faint = palette.dim(palette.foreground, palette.background);
                read(faint, palette.background, 3.9);
                let selection = palette.selection_background.unwrap();
                read(palette.selection_foreground.unwrap(), selection, 4.5);
                read(palette.cursor.unwrap(), palette.background, 3.);
            }
        }
        // Other sets and colours stay.
        let kitty = Palette::default();
        assert_eq!(kitty.legible(0x0d73cc, 0xcc0403), 0x0d73cc);
        let vela = kitty.with_theme(vela_core::appearance::VELA_LIGHT.terminal_colors());
        assert_eq!(vela.legible(0xfefefe, 0xffffff), 0xfefefe);
    }

    #[test]
    fn palette_cube_grey_and_truecolor() {
        let palette = Palette::default();
        let overrides = Colors::default();
        assert_eq!(
            palette.color(Color::Named(NamedColor::Red), &overrides),
            0xcc0403
        );
        assert_eq!(palette.color(Color::Indexed(15), &overrides), 0xffffff);
        assert_eq!(palette.color(Color::Indexed(202), &overrides), 0xff5f00);
        assert_eq!(palette.color(Color::Indexed(232), &overrides), 0x080808);
        assert_eq!(palette.color(Color::Indexed(255), &overrides), 0xeeeeee);
        assert_eq!(
            palette.color(
                Color::Spec(Rgb {
                    r: 15,
                    g: 64,
                    b: 200
                }),
                &overrides
            ),
            0x0f40c8
        );
    }
}
