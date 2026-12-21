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
