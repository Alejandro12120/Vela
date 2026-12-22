//! Shared motion constants and helpers, as GPUI's `components/motion.rs`:
//! short transitions that never delay input. Rune renders the end state
//! under Reduce Motion.

use rune::{Curve, Easing, El, LoopSpec, Spring, Transition};

/// Colour and opacity, in seconds.
pub const FAST: f32 = 0.12;
/// Position and size, in seconds.
pub const BASE: f32 = 0.18;
/// One spinner turn, in seconds.
pub const SPIN: f64 = 0.9;
/// Period of the connecting pulse, in seconds.
pub const PULSE: f64 = 1.2;

/// GPUI's `SpringConfig::new(520, 44, 1)`: roughly critically damped,
/// settling in about 250 ms.
pub fn spring() -> Spring {
    Spring::from_stiffness_damping(520., 44., 1.)
}

/// Fades the element in from `rise` px below its place, as GPUI's `appear`.
pub fn appear(el: El, rise: f32) -> El {
    el.transition(Transition::offset(0., rise).combined(Transition::opacity()))
}

/// GPUI's `ease_out_quint`.
const OUT_QUINT: Easing = Easing::cubic(0.22, 1., 0.36, 1.);

/// Fades the element in from `rise` px below its place over `enter` seconds
/// and out towards `fall` px below it over `exit` seconds.
pub fn rise(el: El, rise: f32, enter: f32, fall: f32, exit: f32) -> El {
    let from = |y| Transition::offset(0., y).combined(Transition::opacity());
    el.transition(Transition::asymmetric(from(rise), from(fall)))
        .transition_motion(
            Curve::tween(enter, OUT_QUINT),
            Curve::tween(exit, OUT_QUINT),
        )
}

/// Fades the element in from `rise` px below its place; it goes at once.
pub fn enter(el: El, rise: f32, secs: f32) -> El {
    let from = Transition::offset(0., rise).combined(Transition::opacity());
    el.transition(Transition::asymmetric(from, Transition::none()))
        .transition_motion(Curve::tween(secs, OUT_QUINT), Curve::tween(secs, OUT_QUINT))
}

/// Fades the element in and out without moving it.
pub fn fade(el: El) -> El {
    el.transition(Transition::opacity())
}

/// Turns the element one full turn per 0.9 s. A spinner shows ongoing work,
/// so it keeps turning under Reduce Motion, as GPUI's does.
pub fn spin(el: El) -> El {
    el.looping(LoopSpec::rotation(SPIN).essential(true))
}

/// Opacity pulse between 0.35 and 1 with a 1.2 s period.
pub fn pulse(el: El) -> El {
    el.looping(LoopSpec::opacity(PULSE, 0., 0.35, 1.))
}

/// A right-pointing chevron turned a quarter clockwise when `expanded`.
pub fn chevron(el: El, expanded: bool) -> El {
    el.rotate(if expanded {
        std::f32::consts::FRAC_PI_2
    } else {
        0.
    })
    .rotate_motion(rune::Anim::from(Spring::new(FAST, 0.)))
}
