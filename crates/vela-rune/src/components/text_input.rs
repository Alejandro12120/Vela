//! GPUI's text field (`components/text_input.rs`): 30 px high (23 px
//! compact), 8 px padding, the panel fill, a 6 px radius and a control
//! border that turns accent with focus and danger when invalid.

use rune::{El, TextEdit, text_input};

use crate::theme::{Theme, type_};

pub fn field(
    key: impl Into<String>,
    label: &str,
    edit: &TextEdit,
    placeholder: &str,
    invalid: bool,
    t: &Theme,
) -> El {
    text_input(edit, type_::BODY)
        .key(key.into())
        .label(label)
        .single_line()
        .h(30.)
        .px(8.)
        .center_y()
        .fill(t.panel)
        .radius(6.)
        .border(1., if invalid { t.danger } else { t.control_border })
        .focus_border(if invalid { t.danger } else { t.accent })
        .no_focus_ring()
        .color(t.text)
        .placeholder(placeholder, t.secondary_text)
        .caret(t.text, t.text_selection)
}

pub fn compact(el: El) -> El {
    el.h(23.)
}
