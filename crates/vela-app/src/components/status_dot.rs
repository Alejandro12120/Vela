use rune::{Color, El, el};

use super::motion;

/// A 7 px status dot. It pulses while `pulse` is set, which is only while
/// connecting.
pub fn status_dot(color: Color, pulse: bool) -> El {
    let dot = el().size(7., 7.).radius(3.5).fill(color);
    if pulse { motion::pulse(dot) } else { dot }
}
