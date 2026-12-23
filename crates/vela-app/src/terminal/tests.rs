//! Terminal tabs in the workspace on Rune's headless runtime: key routing, tab
//! shortcuts, font size for every terminal, Copy on Select, the dock with the
//! tabs and the terminal, clean exits and live palettes.

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use alacritty_terminal::event::{Event as TermEvent, EventListener};
use rune::{Key, KeyEvent, Mods, Runtime};
use vela_core::config::Server;
use vela_terminal::{GridSize, Terminal};

use super::tabs::TEST_COMMAND;
use crate::{
    App,
    components::session_switch::SessionView,
    dialogs, form, sidebar,
    test_support::{SftpServer, connected},
    tests::{click_at, frames, press, rect, right_click, runtime, secondary, server, settle},
    workspace::{Connection, Dialog},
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
        secondary()
    } else {
        ctrl_shift()
    }
}

/// A connected server over the socket-pair SFTP session, showing one
/// terminal tab whose input lands in the returned sink.
fn fixture() -> Option<(Fixture, Sink)> {
    fixture_with(vec![server("a", "Alpha", false)])
}

/// The same with these saved servers. "a" is the connected one.
fn fixture_with(servers: Vec<Server>) -> Option<(Fixture, Sink)> {
    let sftp = SftpServer::start()?;
    let dir = tempfile::tempdir().unwrap();
    let mut rt = runtime(dir.path(), servers);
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
        let connection = connected(&session, SessionView::Files, files);
        s.ws.connections.insert("a".into(), connection);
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
    press(rt, Key::Command('1'), secondary());
    assert_eq!(view(rt), Some(SessionView::Files));
    assert_eq!(*sink.lock().unwrap(), b"a\t\x1b\r\x03");
}

/// The font-size chords: Spanish and US grow, shrink and reset.
fn font_keys() -> [(char, Mods); 4] {
    if cfg!(target_os = "macos") {
        let cmd = secondary();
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
fn the_dock_lays_out_the_tabs() {
    let Some((mut f, _)) = fixture() else {
        return;
    };
    let rt = &mut f.rt;
    assert!(rt.find("terminal-tab/1").is_some());
    rt.click(super::tabs::ADD_KEY);
    frames(rt, 2);
    assert_eq!(tabs(rt), (vec![1, 2], Some(2)));
    assert_eq!(rt.focused_key().as_deref(), Some("terminal/2"));
    rt.click("close-terminal/1");
    frames(rt, 2);
    assert_eq!(tabs(rt), (vec![2], Some(2)));
    // Files keeps the tabs in the strip and hides what is about the terminal,
    // which goes down with it.
    rt.click(SessionView::Files.key());
    frames(rt, 60);
    assert_eq!(view(rt), Some(SessionView::Files));
    assert_eq!(drawn_views(rt), ["session-files"]);
    assert_eq!(tabs(rt).0, vec![2]);
    // A tab shows its terminal under the files.
    rt.click("terminal-tab/2");
    frames(rt, 2);
    assert_eq!(view(rt), Some(SessionView::Both));
    assert_eq!(drawn_views(rt), ["session-files", "session-terminal"]);
    assert_eq!(rt.focused_key().as_deref(), Some("terminal/2"));
    // The last tab leaves the files.
    rt.click("close-terminal/2");
    frames(rt, 2);
    assert_eq!(view(rt), Some(SessionView::Files));
    assert_eq!(rt.focused_key().as_deref(), Some("pane-left/list"));
    // The + starts a shell from there too.
    rt.click(super::tabs::ADD_KEY);
    frames(rt, 2);
    assert_eq!(view(rt), Some(SessionView::Both));
    assert_eq!(tabs(rt).0, vec![3]);
}

#[test]
fn f6_goes_between_the_files_and_the_terminal() {
    let Some((mut f, sink)) = fixture() else {
        return;
    };
    let rt = &mut f.rt;
    // Nothing to go to: the key is the program's.
    press(rt, Key::Function(6), Mods::NONE);
    assert_eq!(*sink.lock().unwrap(), b"\x1b[17~");
    sink.lock().unwrap().clear();
    press(rt, Key::Command('3'), ctrl());
    assert_eq!(view(rt), Some(SessionView::Both));
    assert_eq!(rt.focused_key().as_deref(), Some("terminal/1"));
    press(rt, Key::Function(6), ctrl());
    assert_eq!(rt.focused_key().as_deref(), Some("pane-left/list"));
    press(rt, Key::Tab, Mods::NONE);
    assert_eq!(rt.focused_key().as_deref(), Some("pane-right/list"));
    press(rt, Key::Function(6), Mods::NONE);
    assert_eq!(rt.focused_key().as_deref(), Some("terminal/1"));
    press(rt, Key::Function(6), ctrl());
    assert_eq!(rt.focused_key().as_deref(), Some("pane-right/list"));
    // What is typed over the files doesn't reach the shell.
    press(rt, Key::Text("x".into()), Mods::NONE);
    press(rt, Key::Escape, Mods::NONE);
    assert!(sink.lock().unwrap().is_empty());
}

#[test]
fn activity_takes_the_place_of_the_terminal_and_gives_it_back() {
    let Some((mut f, sink)) = fixture() else {
        return;
    };
    let rt = &mut f.rt;
    for shown in [SessionView::Terminal, SessionView::Both] {
        rt.click(shown.key());
        frames(rt, 2);
        rt.click(crate::dock::TOGGLE);
        frames(rt, 2);
        assert!(rt.find(crate::dock::PANEL).is_some());
        assert!(rt.find("session-terminal").is_none());
        press(rt, Key::Text("x".into()), Mods::NONE);
        assert!(sink.lock().unwrap().is_empty());
        rt.click(crate::dock::TOGGLE);
        frames(rt, 2);
        assert_eq!(view(rt), Some(shown));
        assert_eq!(rt.focused_key().as_deref(), Some("terminal/1"));
        // Its tab does the same as the button.
        rt.click(crate::dock::TOGGLE);
        frames(rt, 2);
        rt.click("terminal-tab/1");
        frames(rt, 2);
        assert_eq!(rt.focused_key().as_deref(), Some("terminal/1"));
    }
}

/// The program in the terminal hears of one new size, not of each on the way.
#[test]
fn dragging_the_divider_resizes_the_terminal_once() {
    let Some((mut f, _)) = fixture() else {
        return;
    };
    let rt = &mut f.rt;
    let rows = |rt: &Runtime<App>| {
        let pane = rt.state.ws.terminal("a", 1).unwrap();
        pane.grid_size().unwrap().rows
    };
    press(rt, Key::Command('3'), ctrl());
    // The dock slides to its place.
    frames(rt, 60);
    let [x, y, w, _] = rect(rt, "dock-divider");
    // The size has to settle before the drag, as it does for a hand.
    std::thread::sleep(Duration::from_millis(150));
    let before = rows(rt);
    let (x, y) = (x + w / 2., y + 4.);
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    let mut sizes = std::collections::BTreeSet::new();
    let start = Instant::now();
    for step in 1..=20 {
        rt.pointer_move(x, y - 4. * step as f32);
        frames(rt, 1);
        sizes.insert(rows(rt));
    }
    let quick = start.elapsed() < Duration::from_millis(100);
    rt.pointer_up(x, y - 80.);
    settle(rt, |app| {
        let pane = app.ws.terminal("a", 1).unwrap();
        pane.grid_size().unwrap().rows > before + 3
    });
    sizes.remove(&before);
    assert!(!quick || sizes.len() <= 1, "{before}: {sizes:?}");
    // The shell still has the keys.
    assert_eq!(rt.focused_key().as_deref(), Some("terminal/1"));
    assert_eq!(rt.state.ws.settings.files.dock_height, 316.);
    // It is the same for every server and view, and a double click resets it.
    rt.frame(1.);
    for _ in 0..2 {
        click_at(rt, (x, y - 80.));
    }
    assert_eq!(rt.state.ws.settings.files.dock_height, 236.);
}

#[test]
fn appearance_changes_reach_running_terminals() {
    let Some((mut f, _)) = fixture() else {
        return;
    };
    use vela_core::appearance::{ANSI_DARK, ANSI_LIGHT, Scheme};
    let rt = &mut f.rt;
    for (scheme, dark_theme, background, ansi) in [
        (Scheme::Light, "vela", 0xffffff, ANSI_LIGHT),
        (Scheme::Dark, "vela", 0x1c1c1c, ANSI_DARK),
        (Scheme::Dark, "bosque", 0x171f1b, ANSI_DARK),
        (Scheme::Light, "bosque", 0xffffff, ANSI_LIGHT),
    ] {
        rt.update(|s: &mut App, _| {
            s.ws.appearance.settings.scheme = scheme;
            s.ws.appearance.settings.dark_theme = dark_theme.into();
        });
        frames(rt, 3);
        let pane = rt.state.ws.terminal("a", 1).unwrap();
        assert_eq!(pane.palette.background, background);
        assert_eq!(pane.palette.ansi, ansi.map(|color| color >> 8));
        // What programs that ask for the colors are told.
        let told = pane.terminal.as_ref().unwrap().listener.io.lock().unwrap();
        assert_eq!(told.palette.background, background);
    }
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
        rows(&files.local) && rows(files.remote.as_ref().unwrap())
    });
    frames(rt, 60);
    // The list also keeps a few rows below the window for a while.
    let drawn = |rt: &Runtime<App>| -> Vec<(String, [f32; 4], f32)> {
        rt.elements()
            .into_iter()
            .filter(|e| e.visible[1] < 700.)
            .filter(|e| {
                ["session-body", "session-actions", "/dock/"]
                    .iter()
                    .any(|part| e.path.contains(part))
            })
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

/// The strip is one moving edge: the files end where it begins and the
/// terminal begins where it ends, in every frame, so neither shows through the
/// other on glass nor leaves a gap. The text goes with it, or stays if it
/// already reaches the bottom, and the program hears of one new size at most.
/// The same when a change is taken back halfway.
#[test]
fn a_switch_moves_one_edge_between_the_files_and_the_terminal() {
    use alacritty_terminal::vte::ansi::Processor;
    for glass in [false, true] {
        let Some((mut f, _)) = fixture() else {
            return;
        };
        let rt = &mut f.rt;
        rt.state.ws.appearance.settings.glass.enabled = glass;
        let shell = rt.state.ws.terminal("a", 1).unwrap();
        let lines: String = (1..200).map(|line| format!("line {line}\r\n")).collect();
        let engine = shell.terminal.as_ref().unwrap();
        <Processor>::new().advance(&mut *engine.grid.lock(), lines.as_bytes());
        engine.listener.send_event(TermEvent::Wakeup);
        frames(rt, 60);
        let rows = |app: &App| app.ws.terminal("a", 1).unwrap().grid_size().unwrap().rows;
        let whole = rows(&rt.state);
        // Where the last line of the output is.
        let text = |rt: &Runtime<App>, elements: &[rune::ElementInfo]| {
            let pane = rt.state.ws.terminal("a", 1).unwrap();
            let screen = pane.screen_text();
            let row = screen.lines().position(|line| line == "line 199");
            let row = row.expect("the last line is on screen") as f32;
            let mut newest = elements.iter().rev();
            newest
                .find(|e| e.key.as_deref() == Some("terminal/1/grid"))
                .map(|e| e.rect[1] + row * pane.cell().1)
        };
        // A change of view, whether the text stays, and the frames until the
        // next one.
        let changes = [
            ('3', true, 4),
            ('2', true, 20),
            ('3', true, 20),
            ('2', true, 20),
            ('1', false, 20),
            ('2', false, 20),
            ('1', false, 4),
            ('3', false, 20),
        ];
        for (key, stays, count) in if glass { &changes[2..6] } else { &changes } {
            let (key, stays, count) = (*key, *stays, *count);
            let before = rows(&rt.state);
            let mut sizes = vec![before];
            let mut last = text(rt, &rt.elements());
            rt.key(KeyEvent {
                key: Key::Command(key),
                mods: ctrl(),
            });
            rt.frame(0.);
            for frame in 0..count {
                let at = format!("glass {glass}, Ctrl+{key}, frame {frame}");
                let [_, top, _, height] = rect(rt, "dock-strip");
                let elements = rt.elements();
                for part in &elements {
                    let [_, y, _, h] = part.visible;
                    match part.key.as_deref() {
                        _ if h < 1. => {}
                        Some("session-files") => {
                            assert!((y + h - top).abs() < 1., "{at}: files to {}", y + h);
                            assert!(part.opacity == 1. || h < 20., "{at}: {part:?}");
                        }
                        Some("session-terminal") => {
                            assert!((y - top - height).abs() < 1., "{at}: terminal at {y}");
                        }
                        _ => {}
                    }
                }
                let now = text(rt, &elements);
                if stays {
                    let step = now.unwrap() - last.unwrap();
                    assert!(step.abs() < 1., "{at}: the text jumps {step}");
                }
                last = now;
                sizes.push(rows(&rt.state));
                rt.frame(1. / 40.);
            }
            // The smaller size follows once the terminal is in place, on the
            // clock, so a slow machine may reach it in the cut one too.
            match key {
                '3' if count > 4 => settle(rt, |app| rows(app) < whole),
                '3' => {}
                '2' => assert_eq!(rows(&rt.state), whole),
                _ => assert_eq!(rows(&rt.state), before),
            }
            sizes.push(rows(&rt.state));
            sizes.dedup();
            assert!(sizes.len() <= 2, "glass {glass}, Ctrl+{key}: {sizes:?}");
        }
    }
}

/// Alpha connected and showing its terminal, with Bravo and Charlie saved.
fn three_servers() -> Option<(Fixture, Sink)> {
    let names = [("a", "Alpha"), ("b", "Bravo"), ("c", "Charlie")];
    fixture_with(names.map(|(id, name)| server(id, name, false)).to_vec())
}

/// Alpha is still selected on its terminal, and what is typed reaches it.
#[track_caller]
fn typing_continues(rt: &mut Runtime<App>, sink: &Sink) {
    frames(rt, 30);
    assert_eq!(rt.state.ws.selected.as_deref(), Some("a"));
    assert_eq!(view(rt), Some(SessionView::Terminal));
    assert_eq!(rt.focused_key().as_deref(), Some("terminal/1"));
    sink.lock().unwrap().clear();
    press(rt, Key::Text("ls".into()), Mods::NONE);
    assert_eq!(*sink.lock().unwrap(), b"ls");
}

fn choose(rt: &mut Runtime<App>, server: &str, item: &str) {
    right_click(rt, server);
    rt.click_by_role("menuitem", item);
    frames(rt, 30);
}

#[test]
fn a_servers_menu_leaves_the_selected_terminal_as_it_was() {
    let Some((mut f, sink)) = three_servers() else {
        return;
    };
    let rt = &mut f.rt;
    let fill = |rt: &Runtime<App>, id: &str| {
        let key = format!("{}/card", sidebar::row_key(id));
        let card = rt.elements().into_iter();
        card.filter(|e| e.key.as_deref() == Some(&key))
            .map(|e| e.fill)
            .next()
            .unwrap()
    };
    let (selected, plain) = (fill(rt, "a"), fill(rt, "c"));
    right_click(rt, "c");
    frames(rt, 30);
    let menu = rt.state.ws.row_menu.as_ref().map(|menu| menu.id.as_str());
    assert_eq!(menu, Some("c"));
    assert_eq!(rt.state.ws.selected.as_deref(), Some("a"));
    assert_eq!(view(rt), Some(SessionView::Terminal));
    assert_eq!(fill(rt, "a"), selected);
    assert_eq!(fill(rt, "b"), plain);
    assert!(![selected, plain].contains(&fill(rt, "c")));
    // The two fills are close, so the menu's row has an edge as well.
    let edge = |rt: &Runtime<App>, id: &str| {
        let key = sidebar::select_key(id);
        let mut rows = rt.elements().into_iter();
        rows.find(|e| e.key.as_deref() == Some(&key))
            .and_then(|e| e.border_color)
            .is_some_and(|color| color.a > 0.9)
    };
    assert_eq!(["a", "b", "c"].map(|id| edge(rt, id)), [false, false, true]);
    press(rt, Key::Escape, Mods::NONE);
    assert!(rt.state.ws.row_menu.is_none());
    assert_eq!(*sink.lock().unwrap(), b"", "Escape only closes the menu");
    typing_continues(rt, &sink);
    assert_eq!(fill(rt, "c"), plain);

    // Clicks outside close it too, on another row or on the terminal.
    for key in [sidebar::select_key("b"), "terminal/1".into()] {
        right_click(rt, "c");
        let [x, y, w, h] = rect(rt, &key);
        click_at(rt, (x + w - 40., y + h / 2.));
        assert!(rt.state.ws.row_menu.is_none(), "{key}");
        typing_continues(rt, &sink);
    }
}

#[test]
fn a_servers_menu_acts_on_its_own_server() {
    let Some((mut f, sink)) = three_servers() else {
        return;
    };
    let rt = &mut f.rt;
    let saved = |rt: &Runtime<App>, id: &str| {
        let servers = &rt.state.ws.servers;
        servers.iter().find(|server| server.id == id).cloned()
    };
    choose(rt, "c", "Pin");
    settle(rt, |app| !app.ws.saving);
    assert!(saved(rt, "c").unwrap().pinned);
    assert!(!saved(rt, "a").unwrap().pinned);
    typing_continues(rt, &sink);

    choose(rt, "c", "Edit Server…");
    let Some(Dialog::Form(form)) = &rt.state.ws.dialog else {
        panic!("form");
    };
    assert_eq!(form.id.as_deref(), Some("c"));
    press(rt, Key::Text("Delta".into()), Mods::NONE);
    rt.click(dialogs::CONFIRM);
    settle(rt, |app| app.ws.dialog.is_none());
    assert!(saved(rt, "c").unwrap().name.contains("Delta"));
    typing_continues(rt, &sink);

    choose(rt, "b", "Duplicate…");
    let Some(Dialog::Form(form)) = &rt.state.ws.dialog else {
        panic!("form");
    };
    let name = &form.inputs[form::Field::Name as usize].text;
    assert_eq!((&form.id, name.as_str()), (&None, "Bravo duplicate"));
    rt.click(dialogs::CANCEL);
    typing_continues(rt, &sink);

    rt.update(|s, tx| s.ws.save_mcp(false, tx, |config| config.enabled = true));
    settle(rt, |app| app.ws.mcp_header_status("b").is_visible());
    choose(rt, "b", "MCP Access…");
    let draft = rt.state.ws.mcp.server_draft().unwrap();
    assert_eq!(draft.id, "b");
    press(rt, Key::Escape, Mods::NONE);
    assert!(!rt.state.ws.mcp.is_open());
    typing_continues(rt, &sink);

    choose(rt, "b", "Delete…");
    let question = "Delete “Bravo” from the server list?";
    let texts = rt.elements().into_iter().filter_map(|e| e.text);
    assert!(texts.into_iter().any(|text| text == question));
    rt.click(dialogs::CONFIRM);
    settle(rt, |app| app.ws.dialog.is_none());
    assert!(saved(rt, "b").is_none());
    assert_eq!(rt.state.ws.servers.len(), 2);
    typing_continues(rt, &sink);

    // Its progress and prompts are on its page.
    choose(rt, "c", "Connect");
    assert_eq!(rt.state.ws.selected.as_deref(), Some("c"));
    assert_eq!(view(rt), Some(SessionView::Terminal));
}

/// Its page shows it, as "Connect" does.
#[test]
fn a_new_terminal_on_another_server_goes_to_it() {
    let (Some((mut f, _)), Some(other)) = (three_servers(), SftpServer::start()) else {
        return;
    };
    let rt = &mut f.rt;
    let session = other.session.clone();
    rt.update(move |s: &mut App, _| {
        let files = s.ws.new_files("b", "b", session.clone(), "/".into());
        let connection = connected(&session, SessionView::Files, files);
        s.ws.connections.insert("b".into(), connection);
    });
    frames(rt, 3);
    choose(rt, "b", "New Terminal");
    assert_eq!(rt.state.ws.selected.as_deref(), Some("b"));
    let Some(Connection::Connected {
        view, terminals, ..
    }) = rt.state.ws.connections.get("b")
    else {
        panic!("b is connected");
    };
    assert_eq!(*view, SessionView::Both);
    let id = terminals.active.expect("a tab");
    assert_eq!(rt.focused_key(), Some(format!("terminal/{id}")));
}

#[test]
fn disconnecting_another_server_keeps_the_selected_one() {
    let (Some((mut f, sink)), Some(other)) = (three_servers(), SftpServer::start()) else {
        return;
    };
    let rt = &mut f.rt;
    let session = other.session.clone();
    rt.update(move |s: &mut App, _| {
        let files = s.ws.new_files("b", "b", session.clone(), "/".into());
        let connection = connected(&session, SessionView::Files, files);
        s.ws.connections.insert("b".into(), connection);
    });
    frames(rt, 3);
    choose(rt, "b", "Disconnect");
    settle(rt, |app| !app.ws.connections.contains_key("b"));
    typing_continues(rt, &sink);
}
