//! Headless Rune runtime tests: the real layout engine and input routing on a
//! virtual clock, without a window.

use rune::{Env, Key, KeyEvent, Mods, Runtime};

use super::*;

fn app_with(root: &std::path::Path) -> App {
    let mut app = App::load();
    app.files = files::FilesPane::open(root);
    app.force_dark = Some(false);
    app
}

fn runtime(app: App) -> Runtime<App> {
    let mut rt = Runtime::new(
        app,
        view,
        (1100.0, 700.0),
        Env {
            system_dark: false,
            scale: 1.0,
        },
    );
    rt.frame(0.0);
    rt
}

fn big_dir(n: usize) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for i in 0..n {
        std::fs::write(dir.path().join(format!("file-{i:05}.txt")), b"").unwrap();
    }
    dir
}

#[test]
fn ten_thousand_rows_mount_only_the_visible_window_and_scroll() {
    let dir = big_dir(10_000);
    let mut rt = runtime(app_with(dir.path()));
    assert_eq!(rt.state.files.rows.len(), 10_000);
    assert!(
        rt.find("f/file-00000.txt").is_some(),
        "first row is mounted"
    );
    assert!(
        rt.find("f/file-09999.txt").is_none(),
        "last row is not built"
    );
    let (x, y) = rt.find(files::LIST_KEY).unwrap();
    for _ in 0..200 {
        rt.wheel(x, y, -400.0);
        rt.frame(1.0 / 60.0);
    }
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    assert!(
        rt.find("f/file-00000.txt").is_none(),
        "scrolled past the top rows"
    );
    let built = (0..10_000)
        .filter(|i| rt.find(&format!("f/file-{i:05}.txt")).is_some())
        .count();
    assert!(
        built > 0 && built < 400,
        "only a window of rows is built: {built}"
    );
}

#[test]
fn click_shift_click_and_keyboard_select_rows() {
    let dir = big_dir(50);
    let mut rt = runtime(app_with(dir.path()));
    let (x, y) = rt.find("f/file-00002.txt").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.files.cursor, Some(2));
    rt.key(KeyEvent {
        key: Key::Down,
        mods: Mods::SHIFT,
    });
    rt.key(KeyEvent {
        key: Key::Down,
        mods: Mods::SHIFT,
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.files.selection_count(), 3);
    rt.key(KeyEvent {
        key: Key::End,
        mods: Mods::NONE,
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.files.cursor, Some(49));
    assert!(
        rt.find("f/file-00049.txt").is_some(),
        "End reveals the last row"
    );
}

#[test]
fn a_key_reaches_the_pty_input_encoder() {
    let dir = big_dir(1);
    let mut app = app_with(dir.path());
    app.view = View::Terminal;
    app.terminal = TermPane::new(
        imported::ImportedConfig::default(),
        vela_core::settings::TerminalColorSource::Theme,
        Default::default(),
        None,
        None,
    )
    .with_shell("/bin/sh", &["-c", "sleep 5"]);
    let mut rt = runtime(app);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.terminal.started(),
        "the shell starts on first layout"
    );
    let (x, y) = rt.find("terminal").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    let ctrl = Mods {
        ctrl: true,
        cmd: true,
        ..Mods::NONE
    };
    rt.key(KeyEvent {
        key: Key::Command('c'),
        mods: ctrl,
    });
    rt.key(KeyEvent {
        key: Key::Up,
        mods: Mods::NONE,
    });
    rt.key(KeyEvent {
        key: Key::Text("é".into()),
        mods: Mods::NONE,
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.terminal.sent,
        vec![
            b"\x03".to_vec(),
            b"\x1b[A".to_vec(),
            "é".as_bytes().to_vec()
        ]
    );
    // Ctrl+Shift+'*' (Ctrl+Shift+'+' on a Spanish layout) grows the font and refits the grid.
    let before = rt.state.terminal.font_size();
    rt.key(KeyEvent {
        key: Key::Command('*'),
        mods: Mods {
            shift: true,
            ..ctrl
        },
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.terminal.font_size(), before + 1.0);
}

#[test]
fn two_panes_at_fractional_scale_select_rows_on_both_sides() {
    let local = big_dir(10_000);
    let far = big_dir(5);
    let mut app = app_with(local.path());
    app.remote = Some(remote::Remote::fake(far.path()));
    let mut rt = Runtime::new(
        app,
        view,
        (1100.0, 700.0),
        Env {
            system_dark: false,
            scale: 1.25,
        },
    );
    rt.frame(0.0);
    let (x, y) = rt.find("f/file-00001.txt").expect("local row mounted");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.files.cursor, Some(1));
    let (x, y) = rt.find("r/file-00003.txt").expect("remote row mounted");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.remote.as_ref().unwrap().pane.cursor, Some(3));
}
