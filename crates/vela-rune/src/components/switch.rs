//! GPUI's 28×16 px switch with a 12 px thumb.

use rune::{Color, El, el, row};

use crate::theme::Theme;

pub fn switch(key: impl Into<String>, label: &str, checked: bool, enabled: bool, t: &Theme) -> El {
    let track = row()
        .key(key.into())
        .role("switch")
        .label(label)
        .checked(checked)
        .size(28., 16.)
        .px(1.)
        .items_center()
        .radius(8.)
        .border(1., if checked { t.accent } else { t.control_border })
        .fill(if checked { t.accent } else { t.hover })
        .focus_border(t.text)
        .no_focus_ring()
        .child(el().size(12., 12.).radius(6.).fill(thumb_color(checked, t)));
    let track = if checked { track.justify_end() } else { track };
    if enabled {
        track.focusable(true)
    } else {
        track.opacity(0.55).disabled(true).help("Unavailable")
    }
}

pub fn thumb_color(checked: bool, t: &Theme) -> Color {
    if checked { t.raised } else { t.secondary_text }
}
