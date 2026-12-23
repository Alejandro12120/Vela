//! Shared motion constants and helpers: short transitions that never delay
//! input. Under Reduce Motion Rune drops movement but still fades, so the helpers
//! take `still` ([`Theme::still`](crate::theme::Theme)) and then show the end
//! state at once.

use rune::{Curve, Easing, El, LoopSpec, Spring, SpringPair, Transition, el};

/// Colour and opacity, in seconds.
pub const FAST: f32 = 0.12;
/// Position and size, in seconds.
pub const BASE: f32 = 0.18;
/// One spinner turn, in seconds.
pub const SPIN: f64 = 0.9;
/// Period of the connecting pulse, in seconds.
pub const PULSE: f64 = 1.2;

/// A spring of stiffness 520, damping 44 and mass 1: roughly critically damped,
/// settling in about 250 ms.
pub fn spring() -> Spring {
    Spring::from_stiffness_damping(520., 44., 1.)
}

/// The spring of server cards making room for a dragged one and of the dropped
/// card. As quick to answer as [`spring`] but less damped: a card passes its
/// place by about 11 % (5 to 6 px for one row) and rests within 0.3 s.
pub fn reorder_spring() -> Spring {
    Spring::from_stiffness_damping(520., 26., 1.)
}

/// How long a view takes to reach its place on [`spring`]: 98 % of the way.
pub const MOVE: std::time::Duration = std::time::Duration::from_millis(250);

/// The way out of what a moving edge covers, for the parent's `child_exit`: it
/// stays whole until the edge, on the same [`spring`], has passed over it.
pub fn covered(still: bool) -> Transition {
    if still {
        return Transition::none();
    }
    Transition::opacity()
        .fade_last(0.02)
        .springs(SpringPair::new(spring(), spring()))
}

/// The element and its contents without any transition of their own.
fn whole(el: El) -> El {
    el.mount_whole().transition(Transition::none())
}

/// The element with the fade Rune gives everything that comes and goes, or
/// without it when `still`. What is added to it later needs its own call.
pub fn plain(el: El, still: bool) -> El {
    if still { whole(el) } else { el }
}

/// Fades the element in from `rise` px below its place.
pub fn appear(el: El, rise: f32, still: bool) -> El {
    if still {
        return whole(el);
    }
    el.transition(Transition::offset(0., rise).combined(Transition::opacity()))
}

/// [`appear`] for a part of a view, which goes at once: what was around it
/// already stands in its place.
pub fn arrive(el: El, rise: f32, still: bool) -> El {
    if still {
        return whole(el);
    }
    el.transition(only_in(
        Transition::offset(0., rise).combined(Transition::opacity()),
    ))
}

/// `from` on the way in, and nothing on the way out. `Transition::asymmetric`
/// takes its springs from the way in, so with `Transition::none()` for the way
/// out the element would still fade.
pub fn only_in(from: Transition) -> Transition {
    Transition::asymmetric(from, Transition::none())
        .springs(SpringPair::new(from.springs.enter, Spring::NONE))
}

/// The "ease out quint" curve.
const OUT_QUINT: Easing = Easing::cubic(0.22, 1., 0.36, 1.);

/// Fades the element in from `rise` px below its place over `enter` seconds
/// and out towards `fall` px below it over `exit` seconds.
pub fn rise(el: El, rise: f32, enter: f32, fall: f32, exit: f32, still: bool) -> El {
    if still {
        return whole(el);
    }
    let from = |y| Transition::offset(0., y).combined(Transition::opacity());
    el.transition(Transition::asymmetric(from(rise), from(fall)))
        .transition_motion(
            Curve::tween(enter, OUT_QUINT),
            Curve::tween(exit, OUT_QUINT),
        )
}

/// A menu or popover, from `rise` px towards what opened it. It is readable
/// within a few frames, before what it covers can show through its text.
pub fn pop(el: El, rise: f32, still: bool) -> El {
    self::rise(el, rise, FAST, rise, FAST, still)
}

/// Fades the element in from `rise` px below its place; it goes at once.
pub fn enter(el: El, rise: f32, secs: f32, still: bool) -> El {
    if still {
        return whole(el);
    }
    let from = Transition::offset(0., rise).combined(Transition::opacity());
    el.transition(only_in(from))
        .transition_motion(Curve::tween(secs, OUT_QUINT), Curve::Instant)
}

/// Moves the element in from `rise` px below its place without fading it, for
/// one whose container fades; it goes at once.
pub fn lift(el: El, rise: f32, secs: f32) -> El {
    el.transition(only_in(Transition::offset(0., rise)))
        .transition_motion(Curve::tween(secs, OUT_QUINT), Curve::Instant)
}

/// Fades the element in over `secs` without moving it; it goes at once.
///
/// The transition of an element's last build decides how it leaves, so one that
/// may be removed long after it appeared must not carry an exit fade.
pub fn fade_in(el: El, secs: f32, still: bool) -> El {
    if still {
        whole(el)
    } else {
        el.transition(
            Transition::opacity().springs(SpringPair::new(Spring::new(secs, 0.), Spring::NONE)),
        )
    }
}

/// `view` in the full-size place `key`, for views that take turns there: the
/// one shown before goes at once and this one fades in, or is whole from the
/// first frame when `still`. It is one fade for the whole view, since what the
/// view holds would add its own.
pub fn replace(key: &str, view: El, still: bool) -> El {
    let view = whole(view);
    let place = el().key(key.to_owned()).w_full().h_full().child(view);
    fade_in(place, FAST, still)
}

/// Fades the element in and out without moving it.
pub fn fade(el: El, still: bool) -> El {
    if still {
        return whole(el);
    }
    el.transition(Transition::opacity())
}

/// The dimmed layer behind a dialog: in as the dialog arrives, out faster.
pub fn dim(el: El, still: bool) -> El {
    if still {
        return whole(el);
    }
    el.transition(Transition::opacity()).transition_motion(
        Curve::tween(BASE, Easing::EASE_OUT),
        Curve::tween(FAST, Easing::EASE_OUT),
    )
}

/// Turns the element one full turn per 0.9 s. A spinner shows ongoing work, so
/// it keeps turning under Reduce Motion.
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
