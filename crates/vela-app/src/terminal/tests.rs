//! Terminal tabs in the workspace on Rune's headless runtime: key routing, tab
//! shortcuts, font size for every terminal, Copy on Select, the tab strip and
//! header buttons, clean exits and live palettes.

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use alacritty_terminal::event::{Event as TermEvent, EventListener};
use rune::{Key, KeyEvent, Mods, Runtime};
use vela_terminal::{GridSize, Terminal};

use super::tabs::TEST_COMMAND;
use crate::{
    App,
    components::session_switch::SessionView,
    security::Security,
    test_support::SftpServer,
    tests::{frames, runtime, server, settle},
    workspace::Connection,
};

type Sink = Arc<Mutex<Vec<u8>>>;

struct Fixture {
    rt: Runtime<App>,
    _sftp: SftpServer,
    _dir: tempfile::TempDir,
}

fn ctrl() -> Mods {
    Mods {
        ctrl: true,
        cmd: !cfg!(target_os = "macos"),
        ..Mods::NONE
    }
}

fn ctrl_shift() -> Mods {
    Mods {
        shift: true,
        ..ctrl()
    }
}

/// The platform shortcut modifier: Cmd on macOS, Ctrl+Shift elsewhere.
fn terminal_mods() -> Mods {
    if cfg!(target_os = "macos") {
        Mods {
            cmd: true,
            ..Mods::NONE
        }
    } else {
        ctrl_shift()
    }
}

fn press(rt: &mut Runtime<App>, key: Key, mods: Mods) {
    rt.key(KeyEvent { key, mods });
    frames(rt, 2);
}

/// A connected server over the socket-pair SFTP session, showing one
/// terminal tab whose input lands in the returned sink.
fn fixture() -> Option<(Fixture, Sink)> {
    let sftp = SftpServer::start()?;
    let dir = tempfile::tempdir().unwrap();
    let mut rt = runtime(dir.path(), vec![server("a", "Alpha", false)]);
    // Stream sessions have no system SSH: new tabs run an idle `cat`.
    TEST_COMMAND.with(|command| {
        *command.borrow_mut() = Some(vela_core::TerminalCommand {
            program: "/bin/cat".into(),
            args: Vec::new(),
            env: Vec::new(),
        })
    });
    let session = sftp.session.clone();
    let sink = Sink::default();
    let tab_sink = sink.clone();
    rt.update(move |s: &mut App, tx| {
        let files = s.ws.new_files("a", "a", session.clone(), "/".into());
        s.ws.connections.insert(
            "a".into(),
            Connection::Connected {
                security: Security::of(&session),
                session,
                view: SessionView::Files,
                terminals: Default::default(),
                files,
            },
        );
        let id = s.ws.add_terminal("a").unwrap();
        let pane = s.ws.terminal_mut("a", id).unwrap();
        let mut terminal = Terminal::new(&pane.settings, GridSize::INITIAL);
        terminal.sink = Some(tab_sink);
        pane.attach(terminal);
        s.ws.switch_session_view(SessionView::Terminal, tx);
    });
    frames(&mut rt, 3);
    assert_eq!(rt.focused_key().as_deref(), Some("terminal/1"));
    Some((
        Fixture {
            rt,
            _sftp: sftp,
            _dir: dir,
        },
        sink,
    ))
}

fn tabs(rt: &Runtime<App>) -> (Vec<u64>, Option<u64>) {
    match rt.state.ws.connections.get("a") {
        Some(Connection::Connected { terminals, .. }) => (
            terminals.tabs.iter().map(|tab| tab.id).collect(),
            terminals.active,
        ),
        _ => (Vec::new(), None),
    }
}

fn view(rt: &Runtime<App>) -> Option<SessionView> {
    match rt.state.ws.connections.get("a") {
        Some(Connection::Connected { view, .. }) => Some(*view),
        _ => None,
    }
}

fn font_size(rt: &Runtime<App>, id: u64) -> f32 {
    rt.state.ws.terminal("a", id).unwrap().settings.size
}

#[test]
fn tab_shortcuts_are_consumed_in_terminal_context() {
    let Some((mut f, sink)) = fixture() else {
        return;
    };
    let rt = &mut f.rt;
    let mac = cfg!(target_os = "macos");
    press(rt, Key::Command('t'), terminal_mods());
    assert_eq!(tabs(rt), (vec![1, 2], Some(2)));
    assert_eq!(rt.focused_key().as_deref(), Some("terminal/2"));
    press(rt, Key::Tab, ctrl());
    assert_eq!(tabs(rt).1, Some(1));
    press(rt, Key::Tab, ctrl_shift());
    assert_eq!(tabs(rt).1, Some(2));
    if mac {
        let cmd_shift = Mods {
            cmd: true,
            shift: true,
            ..Mods::NONE
        };
        press(rt, Key::Command(']'), cmd_shift);
        assert_eq!(tabs(rt).1, Some(1));
        press(rt, Key::Command('['), cmd_shift);
    } else {
        press(rt, Key::PageDown, ctrl());
        assert_eq!(tabs(rt).1, Some(1));
        press(rt, Key::PageUp, ctrl());
    }
    assert_eq!(tabs(rt).1, Some(2));
    press(rt, Key::Command('w'), terminal_mods());
    assert_eq!(tabs(rt), (vec![1], Some(1)));
    assert_eq!(rt.focused_key().as_deref(), Some("terminal/1"));
    assert!(sink.lock().unwrap().is_empty());
}

#[test]
fn keyboard_routes_control_text_and_workspace_shortcuts() {
    let Some((mut f, sink)) = fixture() else {
        return;
    };
    let rt = &mut f.rt;
    press(rt, Key::Text("a".into()), Mods::NONE);
    press(rt, Key::Tab, Mods::NONE);
    press(rt, Key::Escape, Mods::NONE);
    press(rt, Key::Enter, Mods::NONE);
    press(rt, Key::Command('c'), ctrl());
    press(rt, Key::Command('c'), terminal_mods());
    assert_eq!(*sink.lock().unwrap(), b"a\t\x1b\r\x03");
    let secondary = if cfg!(target_os = "macos") {
        Mods {
            cmd: true,
            ..Mods::NONE
        }
    } else {
        ctrl()
    };
    press(rt, Key::Command('1'), secondary);
    assert_eq!(view(rt), Some(SessionView::Files));
    assert_eq!(*sink.lock().unwrap(), b"a\t\x1b\r\x03");
}

/// The font-size chords: Spanish and US grow, shrink and reset.
fn font_keys() -> [(char, Mods); 4] {
    if cfg!(target_os = "macos") {
        let cmd = Mods {
            cmd: true,
            ..Mods::NONE
        };
        [('+', cmd), ('=', cmd), ('-', cmd), ('0', cmd)]
    } else {
        let m = ctrl_shift();
        [('*', m), ('+', m), ('_', m), ('=', m)]
    }
}

#[test]
fn font_size_shortcuts_grow_shrink_reset_and_clamp() {
    let Some((mut f, sink)) = fixture() else {
        return;
    };
    let rt = &mut f.rt;
    let [grow_spanish, grow_us, shrink, reset] = font_keys();
    let base = font_size(rt, 1);
    press(rt, Key::Command(grow_spanish.0), grow_spanish.1);
    assert_eq!(font_size(rt, 1), base + 1.);
    press(rt, Key::Command(shrink.0), shrink.1);
    assert_eq!(font_size(rt, 1), base);
    press(rt, Key::Command(grow_us.0), grow_us.1);
    assert_eq!(font_size(rt, 1), base + 1.);
    press(rt, Key::Command(reset.0), reset.1);
    assert_eq!(font_size(rt, 1), base);
    for _ in 0..60 {
        rt.key(KeyEvent {
            key: Key::Command(grow_spanish.0),
            mods: grow_spanish.1,
        });
    }
    frames(rt, 2);
    assert_eq!(font_size(rt, 1), 48.);
    for _ in 0..60 {
        rt.key(KeyEvent {
            key: Key::Command(shrink.0),
            mods: shrink.1,
        });
    }
    frames(rt, 2);
    assert_eq!(font_size(rt, 1), 6.);
    press(rt, Key::Command(reset.0), reset.1);
    assert_eq!(font_size(rt, 1), 11.);
    assert!(sink.lock().unwrap().is_empty());
    // Unshifted Ctrl+'-' and Ctrl+0 are not bound.
    if !cfg!(target_os = "macos") {
        press(rt, Key::Command('-'), ctrl());
        press(rt, Key::Command('0'), ctrl());
        assert_eq!(font_size(rt, 1), 11.);
        assert!(sink.lock().unwrap().is_empty());
    }
}

#[test]
fn font_size_reset_uses_imported_size_outside_clamp() {
    let Some((mut f, _)) = fixture() else {
        return;
    };
    let rt = &mut f.rt;
    let [grow, _, _, reset] = font_keys();
    for base in [4.5, 60.] {
        rt.update(move |s: &mut App, _| {
            let pane = s.ws.terminal_mut("a", 1).unwrap();
            let mut config = pane.settings.clone();
            config.size = base;
            pane.set_settings(config, base);
            assert_eq!(pane.settings.size, base);
        });
        press(rt, Key::Command(grow.0), grow.1);
        assert_eq!(font_size(rt, 1), f32::clamp(base, 6., 48.));
        press(rt, Key::Command(reset.0), reset.1);
        assert_eq!(font_size(rt, 1), base);
    }
}

#[test]
fn font_size_applies_to_all_terminals_and_new_ones() {
    let Some((mut f, _)) = fixture() else {
        return;
    };
    let rt = &mut f.rt;
    let [grow, _, _, reset] = font_keys();
    press(rt, Key::Command('t'), terminal_mods());
    press(rt, Key::Command(grow.0), grow.1);
    assert_eq!(font_size(rt, 1), 12.);
    assert_eq!(font_size(rt, 2), 12.);
    rt.update(|s: &mut App, _| {
        s.ws.add_terminal("a");
    });
    assert_eq!(font_size(rt, 3), 12.);
    rt.update(|s: &mut App, tx| s.ws.select_terminal("a", 1, tx));
    frames(rt, 2);
    press(rt, Key::Command(reset.0), reset.1);
    assert_eq!(font_size(rt, 1), 11.);
    assert_eq!(font_size(rt, 2), 11.);
    assert_eq!(font_size(rt, 3), 11.);
}

#[test]
fn dragging_over_output_copies_it_when_enabled() {
    let Some((mut f, _)) = fixture() else {
        return;
    };
    let rt = &mut f.rt;
    rt.update(|s: &mut App, _| {
        s.ws.terminals_shared.copy_on_select = Some(true);
        let pane = s.ws.terminal_mut("a", 1).unwrap();
        let child = Terminal::spawn(
            "/bin/sh",
            vec!["-c".into(), "printf 'hola\\n'; sleep 2".into()],
            &pane.settings,
            pane.grid_size().unwrap_or(GridSize::INITIAL),
        )
        .unwrap();
        pane.attach(child);
    });
    settle(rt, |s| {
        s.ws.terminal("a", 1)
            .is_some_and(|pane| pane.screen_text().contains("hola"))
    });
    let rect = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("terminal/1/grid") && !e.exiting)
        .unwrap()
        .rect;
    let (x, y) = (rect[0], rect[1]);
    let (cw, ch) = rt.state.ws.terminal("a", 1).unwrap().cell();
    let row = y + ch / 2.;
    rt.pointer_down(x + 1., row);
    frames(rt, 1);
    rt.pointer_move(x + cw * 4. + 1., row);
    frames(rt, 1);
    rt.pointer_up(x + cw * 4. + 1., row);
    frames(rt, 2);
    let copied = rt
        .take_copy_request()
        .map(|write| write.content().text().to_owned());
    assert_eq!(copied.as_deref(), Some("hola"));
}

#[test]
fn a_clean_exit_closes_its_tab_and_the_last_returns_to_files() {
    let Some((mut f, _)) = fixture() else {
        return;
    };
    let rt = &mut f.rt;
    use std::os::unix::process::ExitStatusExt;
    rt.update(|s: &mut App, _| {
        let listener = &s
            .ws
            .terminal("a", 1)
            .unwrap()
            .terminal
            .as_ref()
            .unwrap()
            .listener;
        listener.send_event(TermEvent::ChildExit(std::process::ExitStatus::from_raw(0)));
        listener.finish();
    });
    let start = Instant::now();
    while !tabs(rt).0.is_empty() {
        assert!(start.elapsed() < Duration::from_secs(5), "tab stayed open");
        std::thread::sleep(Duration::from_millis(5));
        frames(rt, 1);
    }
    assert_eq!(view(rt), Some(SessionView::Files));
}

#[test]
fn strip_and_header_lay_out_the_tabs() {
    let Some((mut f, _)) = fixture() else {
        return;
    };
    let rt = &mut f.rt;
    // One tab: no strip; the header's + and "Open in …" buttons.
    assert!(rt.find(super::tabs::STRIP_KEY).is_none());
    assert!(rt.find("new-terminal").is_some());
    assert!(rt.find("open-external-terminal").is_some());
    press(rt, Key::Command('t'), terminal_mods());
    assert!(rt.find(super::tabs::STRIP_KEY).is_some());
    assert!(rt.find("terminal-tab/1").is_some());
    assert!(rt.find("terminal-tab/2").is_some());
    assert!(rt.find("add-terminal-tab").is_some());
    assert!(rt.find("new-terminal").is_none());
    // The tab's close button and the strip's + work.
    rt.click("close-terminal/1");
    frames(rt, 2);
    assert_eq!(tabs(rt), (vec![2], Some(2)));
    assert!(rt.find(super::tabs::STRIP_KEY).is_none());
    // Files hides the terminal buttons and keeps the tabs.
    press(
        rt,
        Key::Command('1'),
        if cfg!(target_os = "macos") {
            Mods {
                cmd: true,
                ..Mods::NONE
            }
        } else {
            ctrl()
        },
    );
    assert!(rt.find("open-external-terminal").is_none());
    assert!(rt.find("new-terminal").is_none());
    assert_eq!(tabs(rt).0, vec![2]);
}

#[test]
fn appearance_changes_reach_running_terminals() {
    let Some((mut f, _)) = fixture() else {
        return;
    };
    let rt = &mut f.rt;
    let before = rt.state.ws.terminal("a", 1).unwrap().palette;
    rt.update(|s: &mut App, _| {
        s.ws.appearance.settings.scheme = vela_core::appearance::Scheme::Dark;
        s.ws.appearance.settings.dark_theme = "bosque".into();
    });
    frames(rt, 3);
    let pane = rt.state.ws.terminal("a", 1).unwrap();
    assert_ne!(pane.palette, before);
    assert_eq!(pane.palette.background, 0x171f1b);
    assert_eq!(
        pane.terminal
            .as_ref()
            .unwrap()
            .listener
            .io
            .lock()
            .unwrap()
            .palette
            .background,
        0x171f1b
    );
}

/// The session views on screen, leaving ones included.
fn drawn_views(rt: &Runtime<App>) -> Vec<&'static str> {
    let elements = rt.elements();
    ["session-files", "session-terminal"]
        .into_iter()
        .filter(|key| {
            elements
                .iter()
                .any(|e| e.key.as_deref() == Some(key) && e.opacity > 0.)
        })
        .collect()
}

#[test]
fn reduce_motion_switches_the_view_and_the_header_at_once() {
    let Some((mut f, _)) = fixture() else {
        return;
    };
    let rt = &mut f.rt;
    rt.set_system_reduced_motion(true);
    // A pane that is still listing changes while the test compares its frames.
    settle(rt, |app| {
        let Some(Connection::Connected { files, .. }) = app.ws.connections.get("a") else {
            return false;
        };
        let rows = |pane: &crate::files::pane::Pane| {
            !pane.tree.rows.is_empty() && pane.tree.rows.iter().all(|row| row.entry().is_some())
        };
        rows(&files.local) && rows(&files.remote)
    });
    frames(rt, 60);
    // The list also keeps a few rows below the window for a while.
    let drawn = |rt: &Runtime<App>| -> Vec<(String, [f32; 4], f32)> {
        rt.elements()
            .into_iter()
            .filter(|e| e.visible[1] < 700.)
            .filter(|e| e.path.contains("session-body") || e.path.contains("session-actions"))
            .map(|e| (e.path, e.rect, e.opacity))
            .collect()
    };
    for key in ['1', '2'] {
        rt.key(KeyEvent {
            key: Key::Command(key),
            mods: ctrl(),
        });
        rt.frame(1. / 60.);
        rt.frame(1. / 60.);
        let first = drawn(rt);
        frames(rt, 30);
        let end = drawn(rt);
        let late: Vec<_> = first
            .iter()
            .filter(|part| !end.contains(part))
            .chain(end.iter().filter(|part| !first.contains(part)))
            .collect();
        assert!(late.is_empty(), "after Ctrl+{key}: {late:#?}");
    }
}

/// The view and the texts in it.
fn contents(rt: &Runtime<App>, view: &str) -> Vec<rune::ElementInfo> {
    let elements = rt.elements();
    let path = &elements
        .iter()
        .find(|e| e.key.as_deref() == Some(view) && !e.exiting)
        .unwrap()
        .path;
    elements
        .iter()
        .filter(|e| e.path == *path || (e.path.starts_with(path) && e.text.is_some()))
        .cloned()
        .collect()
}

/// Frosted glass has no fill to hide one view behind the other, so only the
/// new one may be drawn, from the first frame and with no input afterwards.
#[test]
fn a_switch_never_draws_both_views() {
    for glass in [false, true] {
        let Some((mut f, _)) = fixture() else {
            return;
        };
        let rt = &mut f.rt;
        rt.state.ws.appearance.settings.glass.enabled = glass;
        // The terminal may still be fading in.
        frames(rt, 60);
        for (key, shown) in [('1', "session-files"), ('2', "session-terminal")] {
            rt.key(KeyEvent {
                key: Key::Command(key),
                mods: ctrl(),
            });
            rt.frame(0.);
            for frame in 0..60 {
                let drawn = drawn_views(rt);
                assert!(
                    drawn.is_empty() || drawn == [shown],
                    "glass {glass}, frame {frame}: {drawn:?}"
                );
                // Glass has nothing behind the view to fade in over. On a panel
                // the view and what it holds share one short fade.
                if glass || frame > 11 {
                    for part in contents(rt, shown) {
                        assert!(
                            part.opacity > 0.99,
                            "glass {glass}, frame {frame}: {part:?}"
                        );
                    }
                }
                rt.frame(1. / 60.);
            }
            assert_eq!(drawn_views(rt), [shown]);
        }
    }
}
