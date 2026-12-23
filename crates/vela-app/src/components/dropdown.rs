//! The dropdown: a 4 px padded panel at least 220 px wide and at most 320 px
//! high, on the raised surface with an 8 px radius, a border and a soft shadow,
//! holding 28 px rows.

use rune::{El, col, row, text};

use crate::{
    icons::{IconName, sized},
    theme::{Theme, type_},
};

pub const GAP: f32 = 4.;
pub const ROW: f32 = 28.;

pub fn menu_height(rows: usize, separators: usize) -> f32 {
    (rows as f32 * ROW + separators as f32 * 9. + 10.).min(320.)
}

pub fn panel(key: impl Into<String>, t: &Theme) -> El {
    col()
        .key(key.into())
        .padding(4.)
        .min_w(220.)
        .max_h(320.)
        .radius(8.)
        .border(1., t.border)
        .fill(t.raised)
        .shadow(4., 16., t.overlay)
}

pub fn item(key: impl Into<String>, label: &str, checked: bool, t: &Theme) -> El {
    icon_item(key, None, label, checked, t)
}

/// [`item`] with an icon before its label.
pub fn icon_item(
    key: impl Into<String>,
    icon: Option<El>,
    label: &str,
    checked: bool,
    t: &Theme,
) -> El {
    row()
        .key(key.into())
        .role("menuitemradio")
        .label(label)
        .checked(checked)
        .focusable(true)
        .h(ROW)
        .px(8.)
        .gap(8.)
        .items_center()
        .radius(6.)
        .hover_fill(t.hover)
        .focus_fill(t.selection)
        .no_focus_ring()
        .children(icon)
        .child(
            text(label)
                .font(type_::BODY)
                .color(t.text)
                .grow(1.)
                .shrink()
                .truncate()
                .a11y_hidden(),
        )
        .children(checked.then(|| sized(IconName::Check, 14.).color(t.accent)))
}
