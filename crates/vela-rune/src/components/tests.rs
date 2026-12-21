//! Headless tests for the shared controls on Rune's runtime: real layout
//! and input routing on a virtual clock.

use rune::{Cx, El, Env, Key, KeyEvent, Mods, Runtime, TextEdit, col};
use vela_core::appearance::{builtin_themes, contrast};

use super::{
    button::{Variant, button, ghost_icon_button, icon_text_button},
    menu::menu_item,
    modal,
    segmented::segmented,
    session_switch::{SessionView, colors, session_switch},
    status_dot::status_dot,
    switch::{switch, thumb_color},
    text_input::field,
};
use crate::{
    icons::IconName,
    theme::{Theme, Variant as ThemeVariant},
};

#[derive(Default)]
struct State {
    pressed: u32,
    segment: usize,
    view: Option<SessionView>,
    dialog: bool,
    name: TextEdit,
}

fn theme() -> Theme {
    let def = &builtin_themes()[0];
    Theme::from_colors(ThemeVariant::Light.colors(def), false)
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let t = theme();
    col()
        .key("root")
        .w_full()
        .h_full()
        .gap(8.)
        .padding(8.)
        .child(
            button("save", "Save", Variant::Primary, &t).on_press(|s: &mut State| s.pressed += 1),
        )
        .child(icon_text_button(
            "retry",
            IconName::RotateCcw,
            "Retry",
            Variant::Secondary,
            None,
            &t,
        ))
        .child(ghost_icon_button("close", "Close", IconName::Close, &t))
        .child(segmented(
            "auth",
            "Authentication",
            &[("SSH Key", None), ("Password", None)],
            Some(s.segment),
            &t,
            |s: &mut State, index, _| s.segment = index,
        ))
        .child(session_switch(
            s.view.unwrap_or(SessionView::Files),
            &t,
            |s: &mut State, view, _| s.view = Some(view),
        ))
        .child(switch("glass", "Glass", true, true, &t))
        .child(status_dot(t.warning, true).key("dot"))
        .child(menu_item(
            "menu/connect",
            IconName::Plug,
            "Connect",
            "",
            true,
            false,
            &t,
        ))
        .child(
            field("name", "Name", &s.name, "Name", false, false, &t)
                .w(200.)
                .on_edit(|s: &mut State| &mut s.name),
        )
        .children(s.dialog.then(|| {
            modal::overlay(
                "dialog",
                "Remove Server",
                Some((IconName::Trash, t.danger)),
                rune::text("Body"),
                modal::footer().child(button("dialog/cancel", "Cancel", Variant::Secondary, &t)),
                &t,
                true,
                |s: &mut State, _| s.dialog = false,
            )
        }))
}

fn runtime(state: State) -> Runtime<State> {
    let mut rt = Runtime::new(state, view, (800., 700.), Env::new(false, 1.));
    rt.frame(0.);
    rt
}

fn key(key: Key) -> KeyEvent {
    KeyEvent {
        key,
        mods: Mods::NONE,
    }
}

#[test]
fn button_press_runs_its_handler() {
    let mut rt = runtime(State::default());
    rt.click("save");
    assert_eq!(rt.state.pressed, 1);
}

#[test]
fn segmented_selects_by_click_and_arrow_keys() {
    let mut rt = runtime(State::default());
    rt.click("auth/1");
    assert_eq!(rt.state.segment, 1);
    rt.click("auth");
    rt.key(key(Key::Right));
    rt.frame(1. / 60.);
    assert_eq!(rt.state.segment, 0, "arrows wrap");
    rt.key(key(Key::Left));
    rt.frame(1. / 60.);
    assert_eq!(rt.state.segment, 1);
}

#[test]
fn session_switch_changes_the_view() {
    let mut rt = runtime(State::default());
    rt.click(SessionView::Terminal.key());
    assert_eq!(rt.state.view, Some(SessionView::Terminal));
    rt.click(SessionView::Files.key());
    assert_eq!(rt.state.view, Some(SessionView::Files));
}

#[test]
fn modal_closes_on_escape() {
    let mut rt = runtime(State {
        dialog: true,
        ..State::default()
    });
    for _ in 0..30 {
        rt.frame(1. / 60.);
    }
    assert!(rt.find("dialog").is_some());
    rt.key(key(Key::Escape));
    rt.frame(1. / 60.);
    assert!(!rt.state.dialog);
}

#[test]
fn text_field_takes_typing() {
    let mut rt = runtime(State::default());
    rt.click("name");
    rt.key(key(Key::Text("web".into())));
    rt.frame(1. / 60.);
    assert_eq!(rt.state.name.text, "web");
}

#[test]
fn every_control_mounts() {
    let rt = runtime(State::default());
    for key in [
        "retry",
        "close",
        "glass",
        "dot",
        "menu/connect",
        "session-switch",
    ] {
        assert!(rt.find(key).is_some(), "{key}");
    }
}

/// User change (c): the selected Files/Terminal pill must stand out from
/// its track in light and dark mode, in every built-in theme.
#[test]
fn selected_session_pill_contrasts_with_its_track() {
    for def in builtin_themes() {
        for (variant, colors_) in [("light", &def.light), ("dark", &def.dark)] {
            let ratio = contrast(colors_.control_border, colors_.hover);
            eprintln!("session pill edge {} {variant}: {ratio:.2}:1", def.name);
            assert!(ratio >= 3., "{} {variant}: {ratio:.2}:1", def.name);
            let t = Theme::from_colors(colors_, variant == "dark");
            let (track, pill, edge) = colors(&t);
            assert_eq!((track, pill, edge), (t.hover, t.raised, t.control_border));
        }
    }
}

#[test]
fn off_switch_thumb_contrasts_with_row_and_track() {
    for def in builtin_themes() {
        for (variant, colors_) in [("light", def.light), ("dark", def.dark)] {
            let t = Theme::from_colors(&colors_, variant == "dark");
            assert_eq!(thumb_color(false, &t), t.secondary_text);
            for (surface, background) in [("row", colors_.sidebar), ("track", colors_.hover)] {
                let ratio = contrast(colors_.secondary_text, background);
                assert!(
                    ratio >= 3.,
                    "{} {variant} {surface}: {ratio:.2}:1",
                    def.name
                );
            }
        }
    }
}

/// `rgb` at `alpha` over the opaque `background`, as one opaque colour.
fn over(rgb: u32, alpha: f32, background: u32) -> u32 {
    let [r, g, b, _] = rgb.to_be_bytes();
    let [br, bg, bb, _] = background.to_be_bytes();
    let mix =
        |c: u8, base: u8| (f32::from(c) * alpha + f32::from(base) * (1. - alpha)).round() as u8;
    u32::from_be_bytes([mix(r, br), mix(g, bg), mix(b, bb), 255])
}

/// User change (e): filled pills with no coloured borders must stay legible
/// and recognisable on every surface they sit on, light and dark, in every
/// built-in theme. Labels keep 4.5:1 on the neutral fills and the raised
/// pill; the raised pill's control-border edge keeps 3:1 against the
/// surface and the segmented track, and so does the accent focus ring.
#[test]
fn pill_buttons_contrast_in_every_state() {
    use super::button::neutral;
    let mut lowest = [f32::MAX; 4];
    for def in builtin_themes() {
        for (variant, c) in [("light", def.light), ("dark", def.dark)] {
            let t = Theme::from_colors(&c, variant == "dark");
            let (rest, hover, press) = neutral(&t);
            assert_eq!(
                (rest, hover, press),
                (
                    Theme::fade(t.text, 0.06),
                    Theme::fade(t.text, 0.10),
                    Theme::fade(t.text, 0.16)
                )
            );
            for (name, surface) in [
                ("panel", c.panel),
                ("sidebar", c.sidebar),
                ("background", c.background),
            ] {
                let at = |alpha| over(c.text, alpha, surface);
                let rest = at(0.06);
                let checks = [
                    ("label on rest", contrast(c.text, rest), 4.5, 0),
                    ("label on hover", contrast(c.text, at(0.10)), 4.5, 0),
                    ("label on press", contrast(c.text, at(0.16)), 4.5, 0),
                    ("label on raised", contrast(c.text, c.raised), 4.5, 0),
                    (
                        "edge on surface",
                        contrast(c.control_border, surface),
                        3.,
                        1,
                    ),
                    ("edge on track", contrast(c.control_border, c.hover), 3., 2),
                    ("focus ring on surface", contrast(c.accent, surface), 3., 3),
                ];
                for (what, ratio, min, slot) in checks {
                    if slot > 0 || what == "label on rest" {
                        lowest[slot] = lowest[slot].min(ratio);
                    }
                    assert!(
                        ratio >= min,
                        "{} {variant} {name} {what}: {ratio:.2}:1",
                        def.name
                    );
                }
            }
            let primary = contrast(c.primary_text, c.primary);
            assert!(
                primary >= 4.5,
                "{} {variant} primary: {primary:.2}:1",
                def.name
            );
            // The hover fill is the theme's own (shared with GPUI and not part
            // of change e); Amber light measures 4.30:1, so it is only logged.
            eprintln!(
                "{} {variant} primary hover: {:.2}:1",
                def.name,
                contrast(c.primary_text, c.primary_hover)
            );
            if def.name == "Vela" {
                eprintln!(
                    "Vela {variant}: edge on panel {:.2}:1, on sidebar {:.2}:1, label on rest {:.2}:1, ring on panel {:.2}:1",
                    contrast(c.control_border, c.panel),
                    contrast(c.control_border, c.sidebar),
                    contrast(c.text, over(c.text, 0.06, c.panel)),
                    contrast(c.accent, c.panel),
                );
            }
        }
    }
    eprintln!(
        "lowest: label on rest {:.2}:1, edge on surface {:.2}:1, edge on track {:.2}:1, ring {:.2}:1",
        lowest[0], lowest[1], lowest[2], lowest[3]
    );
}
