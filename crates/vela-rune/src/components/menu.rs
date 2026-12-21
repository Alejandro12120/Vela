//! Menus: GPUI's `menu_item` (28 px rows, 8 px padding, 6 px radius, a
//! 16 px icon and a medium 13 px label) inside the floating `panel`.

use rune::{Color, El, col, el, row, text};

use super::{dropdown, motion};
use crate::{
    icons::{IconName, icon},
    theme::{Theme, type_},
};

pub fn menu_item(
    key: impl Into<String>,
    name: IconName,
    label: &str,
    shortcut: &str,
    enabled: bool,
    danger: bool,
    t: &Theme,
) -> El {
    let (ink, icon_color) = match (enabled, danger) {
        (false, _) => (t.control_border, t.control_border),
        (true, true) => (t.danger, t.danger),
        (true, false) => (t.text, t.secondary_text),
    };
    let item = row()
        .key(key.into())
        .role("menuitem")
        .label(label)
        .h(28.)
        .px(8.)
        .gap(8.)
        .items_center()
        .radius(6.)
        .child(icon(name).color(icon_color))
        .child(
            text(label)
                .font(type_::BODY_MEDIUM)
                .color(ink)
                .grow(1.)
                .shrink()
                .truncate()
                .a11y_hidden(),
        )
        .children((!shortcut.is_empty()).then(|| {
            text(shortcut).font(type_::META).color(if enabled {
                t.secondary_text
            } else {
                t.control_border
            })
        }));
    if enabled {
        item.focusable(true)
            .hover_fill(t.hover)
            .focus_fill(t.selection)
            .no_focus_ring()
    } else {
        item.disabled(true)
    }
}

/// A 1 px separator with 4 px above and below, 9 px in all, as GPUI's.
pub fn separator(t: &Theme) -> El {
    el().h(9.).py(4.).child(el().h(1.).w_full().fill(t.border))
}

/// The floating menu surface: the dropdown panel at `width`, rising 3 px
/// into place.
pub fn panel(key: impl Into<String>, width: f32, t: &Theme) -> El {
    motion::appear(dropdown::panel(key, t).w(width).min_w(width), 3.)
}

/// A column that ignores the dropdown's minimum width.
pub fn items() -> El {
    col().w_full()
}

pub fn transparent() -> Color {
    Color::TRANSPARENT
}
