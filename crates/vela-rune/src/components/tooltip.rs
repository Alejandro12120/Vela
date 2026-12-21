//! Tooltips, as GPUI's `context_menu::tooltip_surface`: 8×4 px padding, 6 px
//! radius, a 1 px border on the raised surface and 12 px text. Rune draws
//! `El::help` tooltips; this sets their look once per frame.

use rune::{Cx, HelpLook};

use crate::theme::{Theme, type_};

pub fn look(t: &Theme) -> HelpLook {
    HelpLook::system(t.dark)
        .fill(t.raised)
        .ink(t.text)
        .ring(1., t.border)
        .radius(6.)
        .padding(8., 4.)
        .font(type_::META)
        .max_width(Some(280.))
        .shadows([])
        .arrow(0.)
}

pub fn install<S>(cx: &mut Cx<S>, t: &Theme) {
    cx.help_look(look(t));
}
