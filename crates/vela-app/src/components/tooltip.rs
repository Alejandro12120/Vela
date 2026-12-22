//! Tooltips: 8×4 px padding, 6 px radius, a 1 px border and a small shadow on the
//! raised surface and 12 px text. Rune draws `El::help` tooltips; this sets their look once
//! per frame.

use rune::{Cx, HelpLook, Shadow};

use crate::theme::{Theme, type_};

/// The offset and blur of the shadow that lifts a tooltip off the content.
pub const SHADOW: [f32; 2] = [2., 8.];

pub fn look(t: &Theme) -> HelpLook {
    HelpLook::system(t.dark)
        .fill(t.raised)
        .ink(t.text)
        .ring(1., t.border)
        .radius(6.)
        .padding(8., 4.)
        .font(type_::META)
        .max_width(Some(280.))
        .shadows([Shadow {
            x: 0.,
            y: SHADOW[0],
            blur: SHADOW[1],
            spread: 0.,
            color: t.overlay,
            inset: false,
        }])
        .arrow(0.)
}

pub fn install<S>(cx: &mut Cx<S>, t: &Theme) {
    cx.help_look(look(t));
}
