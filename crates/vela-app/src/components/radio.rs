use rune::{Color, El, el};

use crate::theme::Theme;

/// A 13 px radio mark: a 4 px accent ring when selected, a control border
/// otherwise. GPUI rounds its 1.5 px border to 2 device pixels at scale 1.25;
/// Rune rounds down, so it takes 1.6 px.
pub fn radio_dot(selected: bool, t: &Theme) -> El {
    let dot = el().size(13., 13.).radius(6.5).fill(Color::TRANSPARENT);
    if selected {
        dot.border(4., t.accent)
    } else {
        dot.border(1.6, t.control_border)
    }
}
