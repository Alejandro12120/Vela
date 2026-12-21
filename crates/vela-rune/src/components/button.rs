//! Buttons, as GPUI's `components/button.rs`: a 30 px shell with a 6 px
//! radius and a 1 px border, medium 13 px text.

use rune::{Color, El, row, text};

use crate::{
    icons::{IconName, icon, sized},
    theme::{Theme, type_},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    Primary,
    Secondary,
    Selected,
}

fn text_color(variant: Variant, t: &Theme) -> Color {
    match variant {
        Variant::Primary => t.primary_text,
        Variant::Secondary | Variant::Selected => t.text,
    }
}

/// The shared shell: fill, border, hover, press and keyboard focus colours.
pub fn shell(key: impl Into<String>, variant: Variant, t: &Theme) -> El {
    let (fill, border, hover) = match variant {
        Variant::Primary => (t.primary, t.primary, t.primary_hover),
        Variant::Secondary => (t.panel, t.control_border, t.hover),
        Variant::Selected => (t.selection, t.accent, t.selection),
    };
    row()
        .key(key.into())
        .role("button")
        .focusable(true)
        .h(30.)
        .px(8.)
        .items_center()
        .justify_center()
        .radius(6.)
        .border(1., border)
        .fill(fill)
        .hover_fill(hover)
        .press_fill(t.selection)
        .press_color(t.text)
        .focus_border(t.accent)
        .no_focus_ring()
}

pub fn button(key: impl Into<String>, label: &str, variant: Variant, t: &Theme) -> El {
    shell(key, variant, t).label(label).child(
        text(label)
            .font(type_::BODY_MEDIUM)
            .color(text_color(variant, t))
            .a11y_hidden(),
    )
}

/// A button holding only an icon; `label` names it for assistive technology.
pub fn icon_button(
    key: impl Into<String>,
    label: &str,
    name: IconName,
    variant: Variant,
    t: &Theme,
) -> El {
    shell(key, variant, t)
        .label(label)
        .child(icon(name).color(text_color(variant, t)))
}

/// A leading icon and a text label, 6 px apart. `tone` recolours both, for
/// example the danger colour.
pub fn icon_text_button(
    key: impl Into<String>,
    name: IconName,
    label: &str,
    variant: Variant,
    tone: Option<Color>,
    t: &Theme,
) -> El {
    let color = tone.unwrap_or_else(|| text_color(variant, t));
    shell(key, variant, t)
        .gap(6.)
        .label(label)
        .child(icon(name).color(color))
        .child(
            text(label)
                .font(type_::BODY_MEDIUM)
                .color(color)
                .a11y_hidden(),
        )
}

/// A borderless 28 px icon control for dialog headers: the 16 px icon is
/// secondary text that turns primary on hover; keyboard focus draws the
/// accent border.
pub fn ghost_icon_button(key: impl Into<String>, label: &str, name: IconName, t: &Theme) -> El {
    row()
        .key(key.into())
        .role("button")
        .label(label)
        .focusable(true)
        .size(28., 28.)
        .items_center()
        .justify_center()
        .radius(6.)
        .border(1., Color::TRANSPARENT)
        .hover_group()
        .hover_fill(t.hover)
        .press_fill(t.selection)
        .focus_border(t.accent)
        .no_focus_ring()
        .child(sized(name, 16.).color(t.secondary_text).group_color(t.text))
}

/// A borderless 18 px control for compact tab strips, with a 12 px icon.
pub fn tab_icon_button(key: impl Into<String>, label: &str, name: IconName, t: &Theme) -> El {
    row()
        .key(key.into())
        .role("button")
        .label(label)
        .focusable(true)
        .size(18., 18.)
        .items_center()
        .justify_center()
        .radius(4.)
        .hover_group()
        .hover_fill(Theme::fade(t.text, 0.10))
        .press_fill(Theme::fade(t.text, 0.16))
        .focus_fill(t.selection)
        .no_focus_ring()
        .child(sized(name, 12.).color(t.secondary_text).group_color(t.text))
}
