//! GPUI's dropdown (`components/dropdown.rs`): a 4 px padded panel at least
//! 220 px wide and at most 320 px high, on the raised surface with an 8 px
//! radius, a border and a soft shadow, holding 28 px rows.

use rune::{El, col, row, text};

use crate::{
    icons::{IconName, sized},
    theme::{Theme, type_},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement {
    Below,
    Above,
}

pub const GAP: f32 = 4.;
pub const ROW: f32 = 28.;

/// Where a menu of `menu_height` fits around `trigger` (`[x, y, w, h]`)
/// inside a viewport of `viewport_h`, as GPUI's `place`.
pub fn place(trigger: [f32; 4], viewport_h: f32, menu_height: f32) -> Option<Placement> {
    let (top, bottom) = (trigger[1], trigger[1] + trigger[3]);
    if top < 0. || bottom > viewport_h {
        return None;
    }
    let needed = menu_height + GAP;
    if viewport_h - bottom >= needed {
        Some(Placement::Below)
    } else if top >= needed {
        Some(Placement::Above)
    } else {
        None
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    fn trigger(top: f32) -> [f32; 4] {
        [20., top, 200., 28.]
    }

    #[test]
    fn menu_fits_below_when_there_is_room() {
        assert_eq!(
            place(trigger(100.), 600., menu_height(4, 0)),
            Some(Placement::Below)
        );
    }

    #[test]
    fn menu_goes_above_when_only_the_top_has_room() {
        assert_eq!(
            place(trigger(200.), 230., menu_height(2, 0)),
            Some(Placement::Above)
        );
    }

    #[test]
    fn menu_is_none_when_neither_side_fits() {
        assert_eq!(place(trigger(50.), 100., menu_height(2, 0)), None);
    }

    #[test]
    fn menu_is_none_when_the_trigger_is_partly_scrolled_out() {
        assert_eq!(place(trigger(-4.), 600., menu_height(2, 0)), None);
        assert_eq!(place(trigger(590.), 600., menu_height(2, 0)), None);
    }

    #[test]
    fn menu_height_is_capped_at_320() {
        assert_eq!(menu_height(3, 1), 103.);
        assert_eq!(menu_height(100, 10), 320.);
    }
}
