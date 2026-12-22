//! GPUI's glass opacity slider: 200 px wide, 24 px high, a 4 px track and a
//! 14 px knob, 30–100 % in 5 % steps.

use rune::{El, el};

use crate::theme::Theme;

pub const MIN: u8 = 30;
pub const MAX: u8 = 100;
pub const STEP: u8 = 5;
pub const WIDTH: f32 = 200.;
const KNOB: f32 = 14.;

/// The value at `x` points from the track's left edge.
pub fn value_at(x: f32, width: f32) -> u8 {
    let fraction = (x / width).clamp(0., 1.);
    let steps = (MAX - MIN) / STEP;
    MIN + (fraction * f32::from(steps)).round() as u8 * STEP
}

/// The value one key press away, or `None` for other keys.
pub fn step(key: &rune::Key, value: u8) -> Option<u8> {
    Some(match key {
        rune::Key::Left => value.saturating_sub(STEP).max(MIN),
        rune::Key::Right => value.saturating_add(STEP).min(MAX),
        rune::Key::Home => MIN,
        rune::Key::End => MAX,
        _ => return None,
    })
}

pub fn slider(key: impl Into<String>, label: &str, value: u8, enabled: bool, t: &Theme) -> El {
    let fraction = f32::from(value.clamp(MIN, MAX) - MIN) / f32::from(MAX - MIN);
    let lead = fraction * WIDTH;
    let body = el()
        .key(key.into())
        .role("slider")
        .label(label)
        .w(WIDTH)
        .h(24.)
        .radius(6.)
        .child(
            el().absolute(0., 10.)
                .w(WIDTH)
                .h(4.)
                .radius(2.)
                .fill(t.border),
        )
        .child(
            el().absolute(0., 10.)
                .w(lead)
                .h(4.)
                .radius(2.)
                .fill(t.accent),
        )
        .child(
            el().absolute(lead - KNOB / 2., 5.)
                .size(KNOB, KNOB)
                .radius(KNOB / 2.)
                .border(2., t.accent)
                .fill(t.raised),
        );
    if enabled {
        body.focusable(true).focus_ring(1., 0., t.accent)
    } else {
        // Settings dims the whole row.
        body.disabled(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointer_clamps_and_rounds_to_five_percent() {
        assert_eq!(value_at(-100., 200.), 30);
        assert_eq!(value_at(107., 200.), 65);
        assert_eq!(value_at(300., 200.), 100);
    }

    #[test]
    fn keys_step_within_the_range() {
        assert_eq!(step(&rune::Key::Left, 30), Some(30));
        assert_eq!(step(&rune::Key::Right, 95), Some(100));
        assert_eq!(step(&rune::Key::Home, 70), Some(30));
        assert_eq!(step(&rune::Key::Enter, 70), None);
    }
}
