use rune::{Color, El, el};

use crate::theme::Theme;

/// A 13 px radio mark: a 4 px accent ring when selected, a control border
/// otherwise. Rune rounds borders down to device pixels, so 1.6 px gives 2 at
/// scale 1.25.
pub fn radio_dot(selected: bool, t: &Theme) -> El {
    let dot = el().size(13., 13.).radius(6.5).fill(Color::TRANSPARENT);
    if selected {
        dot.border(4., t.accent)
    } else {
        dot.border(1.6, t.control_border)
    }
}
