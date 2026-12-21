//! GPUI's text field (`components/text_input.rs`): 30 px high (23 px
//! compact), 8 px padding, the panel fill, a 6 px radius and a control
//! border that turns accent with focus and danger when invalid. Rune
//! starts a fixed-height field's line at the top padding edge, so the
//! vertical padding centres the 18 px line the way GPUI does. Rune draws
//! `focus_border` for keyboard focus only, so callers pass `focused`
//! (tracked with `on_focus_change`) to keep GPUI's accent border after a
//! click or a programmatic focus.

use rune::{El, TextEdit, text_input};

use crate::theme::{Theme, type_};

pub fn field(
    key: impl Into<String>,
    label: &str,
    edit: &TextEdit,
    placeholder: &str,
    invalid: bool,
    focused: bool,
    t: &Theme,
) -> El {
    let focus = if invalid { t.danger } else { t.accent };
    text_input(edit, type_::BODY)
        .key(key.into())
        .label(label)
        .single_line()
        .h(30.)
        .px(8.)
        .py(6.)
        .fill(t.panel)
        .radius(6.)
        .border(
            1.,
            if focused {
                focus
            } else if invalid {
                t.danger
            } else {
                t.control_border
            },
        )
        .focus_border(focus)
        .no_focus_ring()
        .color(t.text)
        .placeholder(placeholder, t.secondary_text)
        .caret(t.accent, t.text_selection)
}

pub fn compact(el: El) -> El {
    el.h(23.).py(2.5)
}
