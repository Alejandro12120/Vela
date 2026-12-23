//! The text field: 30 px high (23 px compact), 8 px padding, the panel fill, a
//! 6 px radius and a control border that turns accent with focus and danger
//! when invalid. Rune starts a fixed-height field's line at the top padding
//! edge, so the vertical padding centres the 18 px line. Rune draws
//! `focus_border` for keyboard focus only, so callers pass `focused` (tracked
//! with `on_focus_change`) to keep the accent border after a click or a
//! programmatic focus.

use std::ops::Range;

use rune::{El, InputPress, TextEdit, Tx, text_input};

use crate::{
    App,
    theme::{Theme, type_},
};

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

pub trait Edits {
    /// Binds the field to its text, and makes a double click select what lies
    /// between slashes and spaces: a whole file name, `ñ-1.tar.gz` included,
    /// where Rune's own words stop at the punctuation.
    fn edits(self, edit: impl Fn(&mut App) -> Option<&mut TextEdit> + Clone + 'static) -> Self;
}

impl Edits for El {
    fn edits(self, edit: impl Fn(&mut App) -> Option<&mut TextEdit> + Clone + 'static) -> Self {
        let clicked = edit.clone();
        self.on_edit_opt(edit)
            .on_input_press(|s: &mut App, press: &InputPress, _: &mut Tx| {
                s.ws.double_click = (press.clicks() == 2 && !press.mods().shift)
                    .then(|| press.glyph_offset().unwrap_or(usize::MAX));
                false
            })
            // Rune has selected its word by now.
            .on_input_selection(move |s: &mut App, _: &mut Tx| {
                if let Some(offset) = s.ws.double_click.take()
                    && let Some(edit) = clicked(s)
                {
                    let range = word_range(&edit.text, offset);
                    edit.set_selection(range.start, range.end);
                }
            })
    }
}

/// The run a double click at `offset` selects: the characters around it that
/// are neither `/` nor whitespace, one `/`, or a run of whitespace. At the end
/// of the text the last character counts as the one under the cursor.
fn word_range(text: &str, offset: usize) -> Range<usize> {
    #[derive(PartialEq)]
    enum Class {
        Slash,
        Space,
        Word,
    }
    let class = |c: char| match c {
        '/' => Class::Slash,
        c if c.is_whitespace() => Class::Space,
        _ => Class::Word,
    };
    let Some((at, under)) = text
        .char_indices()
        .take_while(|(start, _)| *start <= offset)
        .last()
    else {
        return 0..0;
    };
    let after = at + under.len_utf8();
    let kind = class(under);
    if kind == Class::Slash {
        return at..after;
    }
    let start = text[..at]
        .char_indices()
        .rev()
        .take_while(|(_, c)| class(*c) == kind)
        .last()
        .map_or(at, |(start, _)| start);
    let end = text[after..]
        .char_indices()
        .find(|(_, c)| class(*c) != kind)
        .map_or(text.len(), |(end, _)| after + end);
    start..end
}

#[cfg(test)]
mod tests {
    use super::word_range;

    #[test]
    fn a_double_click_selects_the_word_the_slash_or_the_spaces_under_it() {
        let path = "/home/user/a b";
        let (accents, decomposed) = ("/srv/ñandú/x", "/n\u{303}a/x");
        for (name, text, offset, range) in [
            ("inside a segment", path, 3, 1..5),
            ("start of a segment", path, 1, 1..5),
            ("the next segment", path, 9, 6..10),
            ("before the space", path, 11, 11..12),
            ("after the space", path, 13, 13..14),
            ("the first slash", path, 0, 0..1),
            ("the second slash", path, 5, 5..6),
            ("the third slash", path, 10, 10..11),
            ("a slash alone", "/", 1, 0..1),
            ("spaces", "a  b", 1, 1..3),
            ("inside the bytes of an ñ", accents, 6, 5..12),
            ("after the accents", accents, 13, 13..14),
            ("inside a combined character", decomposed, 2, 1..5),
            ("empty", "", 0, 0..0),
            ("empty, past the end", "", 5, 0..0),
            ("the end", path, path.len(), 13..14),
            ("past the end", path, path.len() + 10, 13..14),
        ] {
            assert_eq!(word_range(text, offset), range, "{name}");
        }
    }
}
