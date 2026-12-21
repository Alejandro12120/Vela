use rune::{Color, El, el};

use crate::theme::Theme;

/// A 13 px radio mark: a 4 px accent ring when selected, a 1.5 px control
/// border otherwise.
pub fn radio_dot(selected: bool, t: &Theme) -> El {
    let dot = el().size(13., 13.).radius(6.5).fill(Color::TRANSPARENT);
    if selected {
        dot.border(4., t.accent)
    } else {
        dot.border(1.5, t.control_border)
    }
}
