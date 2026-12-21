//! Minimal repro for the spike's limitation 1 ("`drag_out` was not called
//! for some gestures in the second pane", docs/RUNE_MIGRATION.md): two
//! side-by-side panes, each a scrolling `virtual_rows` list whose rows offer
//! a drag-out, with the spike's handlers (`on_press` that focuses the list,
//! `on_drag_start`, `on_drag_end`). Every gesture direction from rows of
//! both panes must reach `drag_out` and start a host drag.

use std::{borrow::Cow, cell::Cell, rc::Rc};

use rune::{Cx, DragItem, El, Env, GrowthSpec, Runtime, ScrollSpec, Tx, col, el, row, text};

const ROW_H: f32 = 28.;
const ROWS: usize = 40;

#[derive(Default)]
struct State {
    calls: Rc<Cell<u32>>,
    /// The payload is withheld (as the spike's unstaged remote rows are).
    withhold: bool,
    pressed: u32,
}

fn pane(side: &'static str) -> El {
    col()
        .key(format!("{side}-list"))
        .focusable(true)
        .grow(1.)
        .w(0.)
        .min_w(0.)
        .h_full()
        .min_h(0.)
        .scroll(ScrollSpec::default())
        .child(
            col()
                .key(format!("{side}-rows"))
                .px(8.)
                .py(4.)
                .growth(GrowthSpec::default())
                .virtual_rows(
                    ROWS,
                    ROW_H,
                    move |_: &State, i| Cow::Owned(format!("{side}/row-{i}")),
                    move |_: &State, i| {
                        row()
                            .key(format!("{side}/row-{i}"))
                            .h(ROW_H)
                            .px(8.)
                            .role("row")
                            .child(text(format!("file-{i}.txt")).grow(1.).truncate())
                            .on_press(move |s: &mut State, tx: &mut Tx| {
                                s.pressed += 1;
                                tx.focus(format!("{side}-list"), false);
                            })
                            .drag_out(|s: &State| {
                                s.calls.set(s.calls.get() + 1);
                                (!s.withhold).then(|| DragItem::new().file("/tmp/file.txt"))
                            })
                            .on_drag_start(|_: &mut State, _| {})
                            .on_drag_end(|_: &mut State, _, _| {})
                    },
                ),
        )
}

fn view(_: &State, _: &mut Cx<State>) -> El {
    row()
        .key("root")
        .w_full()
        .h_full()
        .child(pane("local"))
        .child(el().w(1.).h_full())
        .child(pane("remote"))
}

fn runtime(withhold: bool) -> Runtime<State> {
    let mut rt = Runtime::new(
        State {
            withhold,
            ..State::default()
        },
        view,
        (868., 600.),
        Env::new(false, 1.),
    );
    rt.frame(0.);
    rt
}

/// Presses a row and moves `steps` points per frame in `(dx, dy)` 12 times.
fn gesture(rt: &mut Runtime<State>, key: &str, (dx, dy): (f32, f32)) -> bool {
    let (x, y) = rt.find(key).expect(key);
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.frame(1. / 60.);
    let mut started = false;
    for step in 1..=12 {
        let (px, py) = (x + dx * step as f32, y + dy * step as f32);
        rt.pointer_move(px, py);
        started |= rt.take_drag_out().is_some();
        rt.frame(1. / 60.);
    }
    let (ex, ey) = (x + dx * 12., y + dy * 12.);
    rt.pointer_up(ex, ey);
    rt.frame(1. / 60.);
    started
}

#[test]
fn every_direction_starts_a_drag_out_in_both_panes() {
    let mut rt = runtime(false);
    for side in ["local", "remote"] {
        for (index, direction) in [
            (2, (4., 0.)),
            (5, (-4., 0.)),
            (8, (0., 4.)),
            (11, (0., -4.)),
            (3, (3., 1.)),
        ] {
            let key = format!("{side}/row-{index}");
            let before = rt.state.calls.get();
            assert!(gesture(&mut rt, &key, direction), "{key} {direction:?}");
            assert_eq!(
                rt.state.calls.get(),
                before + 1,
                "{key}: one payload request"
            );
        }
    }
    assert_eq!(rt.state.pressed, 0, "no gesture fell back to a press");
}

#[test]
fn a_withheld_payload_is_asked_for_once_per_press() {
    // The spike's remote rows return `None` until staging finishes, and for
    // folders. Rune asks once per press, so that gesture starts no drag even
    // if staging finishes before the pointer stops: the user has to drag again.
    let mut rt = runtime(true);
    assert!(!gesture(&mut rt, "remote/row-2", (4., 0.)));
    assert_eq!(rt.state.calls.get(), 1);
    rt.state.withhold = false;
    assert!(gesture(&mut rt, "remote/row-2", (4., 0.)));
}
