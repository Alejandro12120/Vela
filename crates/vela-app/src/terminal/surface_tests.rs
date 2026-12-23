//! The surface's tests: tab state and lifecycle, Run targets, palettes, IME,
//! the PTY reaching the grid, row reuse and font-size refits.

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use alacritty_terminal::{
    event::{Event as TermEvent, EventListener},
    index::{Column, Line, Point as CellPoint, Side},
    selection::{Selection, SelectionType},
    term::cell::Flags,
    vte::ansi::{Color as AnsiColor, NamedColor},
};
use vela_core::{appearance::TerminalColors, settings::TerminalColorSource};
use vela_terminal::{GridSize, Terminal, imported::ImportedConfig};

use super::*;

type Sink = Arc<Mutex<Vec<u8>>>;

fn pane() -> TermPane {
    let config = ImportedConfig::default();
    let size = config.size;
    TermPane::new(1, 1, &config, size, Arc::new(|| {}))
}

/// A pane with an engine that has no process: input lands in the sink.
fn pane_with_sink() -> (TermPane, Sink) {
    let mut pane = pane();
    let sink = Sink::default();
    let mut terminal = Terminal::new(&pane.settings, GridSize::INITIAL);
    terminal.sink = Some(sink.clone());
    pane.attach(terminal);
    (pane, sink)
}

/// A program that keeps the PTY open: `cat` on Unix, an idle `cmd.exe`
/// on Windows.
fn idle_shell() -> (String, Vec<std::ffi::OsString>) {
    #[cfg(unix)]
    {
        ("/bin/cat".into(), Vec::new())
    }
    #[cfg(windows)]
    {
        let cmd = vela_core::platform::system_tool("cmd.exe");
        (
            cmd.to_string_lossy().into_owned(),
            vec!["/D".into(), "/Q".into(), "/K".into()],
        )
    }
}

/// Prints `hola` and stays open for a moment.
fn hola_shell() -> (String, Vec<std::ffi::OsString>) {
    #[cfg(unix)]
    {
        (
            "/bin/sh".into(),
            vec!["-c".into(), "printf 'hola\\n'; sleep 0.5".into()],
        )
    }
    #[cfg(windows)]
    {
        let cmd = vela_core::platform::system_tool("cmd.exe");
        (
            cmd.to_string_lossy().into_owned(),
            vec![
                "/D".into(),
                "/C".into(),
                "echo hola& ping -n 2 127.0.0.1 >NUL".into(),
            ],
        )
    }
}

fn exit_status(code: u32) -> std::process::ExitStatus {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        std::process::ExitStatus::from_raw((code as i32) << 8)
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::ExitStatusExt;
        std::process::ExitStatus::from_raw(code)
    }
}

fn bosque() -> TerminalColors {
    vela_core::appearance::builtin_themes()
        .into_iter()
        .find(|theme| theme.id == "bosque")
        .unwrap()
        .dark
        .terminal
}

#[test]
fn tab_label_falls_back_and_spawn_errors_remain_visible() {
    let mut pane = pane();
    pane.number = 7;
    assert_eq!(pane.label(), "Terminal 7");
    pane.title = Some("remote build".into());
    assert_eq!(pane.label(), "remote build");
    pane.title = Some(String::new());
    assert_eq!(pane.label(), "Terminal 7");
    pane.error = Some("spawn failed".into());
    assert!(pane.failed());
    assert!(pane.started());
}

#[test]
fn tab_changes_ignore_output_and_redraw_but_report_titles_exit_and_spawn_error() {
    let (mut pane, _) = pane_with_sink();
    let mut changes = 0;
    {
        let child = pane.terminal.as_ref().unwrap();
        let mut parser: alacritty_terminal::vte::ansi::Processor =
            alacritty_terminal::vte::ansi::Processor::new();
        parser.advance(&mut *child.grid.lock(), b"ordinary PTY output\r\n");
        child.listener.send_event(TermEvent::Wakeup);
    }
    changes += usize::from(pane.poll().1.tab_changed);
    assert_eq!(changes, 0);
    for (title, expected) in [("build", 1), ("build", 1), ("", 2)] {
        pane.terminal
            .as_ref()
            .unwrap()
            .listener
            .send_event(TermEvent::Title(title.into()));
        changes += usize::from(pane.poll().1.tab_changed);
        assert_eq!(changes, expected);
    }
    pane.terminal.as_ref().unwrap().listener.finish();
    changes += usize::from(pane.poll().1.tab_changed);
    assert_eq!(changes, 3);
    // Restart clears the failed indicator, then the spawn failure sets it.
    let restarted = pane.start(
        vela_core::TerminalCommand {
            program: std::env::temp_dir().join("vela-nonexistent-tab-test-program"),
            args: Vec::new(),
            env: Vec::new(),
        },
        &ImportedConfig::default(),
        ImportedConfig::default().size,
        TerminalColors::default(),
    );
    changes += usize::from(restarted);
    pane.spawn_measured(GridSize::INITIAL);
    changes += usize::from(pane.tab_changed());
    assert_eq!(changes, 5);
    assert!(pane.error.is_some());
}

#[test]
fn running_files_starts_idle_uses_prompt_and_allocates_for_alternate_screen() {
    let (mut pane, _) = pane_with_sink();
    assert_eq!(pane.run_target(), RunTarget::Prompt);
    pane.terminal.as_ref().unwrap().grid.lock().swap_alt();
    assert_eq!(pane.run_target(), RunTarget::NewTab);
    pane.terminal.as_ref().unwrap().grid.lock().swap_alt();
    assert_eq!(pane.run_target(), RunTarget::Prompt);
    pane.stop();
    assert_eq!(pane.run_target(), RunTarget::Start);
}

#[test]
fn hidden_clean_exit_closes_but_failure_and_spawn_error_stay() {
    let mut pane = pane();
    let mut exits = 0;
    for (status, closes) in [(0, true), (1, false)] {
        pane.stop();
        let child = Terminal::new(&pane.settings, GridSize::INITIAL);
        pane.attach(child);
        pane.set_selected(false);
        let before = exits;
        {
            let listener = &pane.terminal.as_ref().unwrap().listener;
            listener.send_event(TermEvent::Title("background task".into()));
            listener.send_event(TermEvent::ChildExit(exit_status(status)));
            listener.finish();
        }
        let (_, lifecycle) = pane.poll();
        exits += usize::from(lifecycle.exited);
        assert_eq!(exits - before, usize::from(closes));
        // Title and ended state coalesce into one lifecycle drain.
        assert!(lifecycle.tab_changed);
        assert_eq!(pane.label(), "background task");
    }
    pane.stop();
    pane.error = Some("spawn failed".into());
    assert!(pane.failed());
    assert!(pane.started());
    assert!(!pane.poll().1.exited);
    assert_eq!(exits, 1);
}

#[test]
fn changing_colors_updates_a_running_pty_palette() {
    let mut pane = pane();
    let (program, args) = idle_shell();
    let child =
        Terminal::spawn(&program, args, &pane.settings, GridSize::INITIAL).expect("isolated PTY");
    let grid = child.grid.clone();
    pane.attach(child);

    pane.set_palette(bosque(), TerminalColorSource::Theme);
    {
        let child = pane.terminal.as_ref().unwrap();
        assert!(Arc::ptr_eq(&child.grid, &grid));
        assert!(!child.ended());
        assert_eq!(pane.palette.background, 0x171f1b);
        assert_eq!(
            child.listener.io.lock().unwrap().palette.background,
            0x171f1b
        );
    }

    let mut kitty = pane.settings.clone();
    kitty.palette.set("color1", "#113355");
    pane.reload(kitty, ImportedConfig::default().size, bosque());
    assert!(Arc::ptr_eq(&pane.terminal.as_ref().unwrap().grid, &grid));
    assert_eq!(pane.palette.ansi[1], 0x113355);
    assert_eq!(pane.palette.background, 0x171f1b);

    let kitty = ImportedConfig {
        path: Some("kitty.conf".into()),
        ..pane.settings.clone()
    };
    pane.set_palette(bosque(), TerminalColorSource::Imported);
    assert_eq!(pane.palette.background, 0x171f1b);
    let size = ImportedConfig::default().size;
    pane.reload(kitty.clone(), size, bosque());
    assert_eq!(pane.palette, kitty.palette);
    pane.reload(ImportedConfig::default(), size, bosque());
    assert_eq!(pane.palette.background, 0x171f1b);
    pane.reload(kitty.clone(), size, bosque());
    assert_eq!(pane.palette, kitty.palette);
    let child = pane.terminal.as_ref().unwrap();
    assert!(Arc::ptr_eq(&child.grid, &grid));
    assert_eq!(child.listener.io.lock().unwrap().palette, kitty.palette);
}

#[test]
fn ime_sends_only_the_utf8_commit() {
    let (mut pane, sink) = pane_with_sink();
    pane.preedit("´");
    assert!(sink.lock().unwrap().is_empty());
    assert_eq!(pane.marked.as_deref(), Some("´"));
    // Keys wait for the composition.
    let key = rune::KeyEvent {
        key: rune::Key::Text("x".into()),
        mods: rune::Mods::NONE,
    };
    assert!(pane.key_bytes(&key).is_none());
    pane.commit("é");
    assert_eq!(*sink.lock().unwrap(), "é".as_bytes());
    assert!(pane.marked.is_none());
}

/// vela-terminal tests its PTY; this is the pane on top: output reaches the
/// rows it draws, and a new layout resizes the grid.
#[test]
fn a_pane_draws_the_output_and_its_layout_resizes_the_grid() {
    let mut pane = pane();
    pane.layout(800., 400., 1.);
    let (program, args) = hola_shell();
    let child = Terminal::spawn(&program, args, &pane.settings, pane.grid_size().unwrap()).unwrap();
    pane.attach(child);
    pane.set_selected(true);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !pane.screen_text().contains("hola") {
        assert!(Instant::now() < deadline, "missing PTY output");
        std::thread::sleep(Duration::from_millis(10));
        pane.poll();
    }
    let (cw, ch) = pane.cell();
    pane.resized = None;
    pane.layout(100. * cw + 12., 30. * ch + 12., 1.);
    let size = pane.grid_size().unwrap();
    assert_eq!((size.cols, size.rows), (100, 30));
    let grid = pane.terminal.as_ref().unwrap().grid.lock();
    assert_eq!((grid.columns(), grid.screen_lines()), (100, 30));
}

/// An incremental refresh keeps unchanged rows and draws what a full rebuild
/// draws.
#[test]
fn reused_rows_match_a_full_rebuild() {
    let mut pane = pane();
    let terminal = Terminal::new(
        &pane.settings,
        GridSize {
            cols: 40,
            rows: 8,
            cell_width: 8,
            cell_height: 16,
        },
    );
    {
        let mut grid = terminal.grid.lock();
        for row in 0..7 {
            let cell = &mut grid.grid_mut()[CellPoint::new(Line(row), Column(2))];
            cell.c = 'x';
            cell.flags = [
                Flags::empty(),
                Flags::UNDERLINE,
                Flags::INVERSE,
                Flags::DIM,
                Flags::BOLD,
                Flags::ITALIC,
                Flags::STRIKEOUT,
            ][row as usize];
        }
        grid.grid_mut()[CellPoint::new(Line(1), Column(2))]
            .set_underline_color(Some(AnsiColor::Named(NamedColor::Red)));
        grid.grid_mut()[CellPoint::new(Line(2), Column(2))].push_zerowidth('\u{301}');
        grid.grid_mut()[CellPoint::new(Line(3), Column(2))].c = '界';
        grid.grid_mut()[CellPoint::new(Line(3), Column(2))].flags = Flags::WIDE_CHAR;
        grid.grid_mut()[CellPoint::new(Line(3), Column(3))].flags = Flags::WIDE_CHAR_SPACER;
    }
    pane.attach(terminal);
    pane.set_selected(true);
    let (cw, ch) = pane.cell();
    pane.layout(40. * cw + 12., 8. * ch + 12., 1.);
    let first = pane.rows.clone();
    let hashes = pane.hashes.clone();
    assert_eq!(first.len(), 8);

    // Nothing changed: every row is the same shaped row.
    pane.refresh();
    assert!(first.iter().zip(&pane.rows).all(|(a, b)| Rc::ptr_eq(a, b)));

    // A selection over rows 4 and 5 rebuilds only those rows.
    {
        let mut grid = pane.terminal.as_ref().unwrap().grid.lock();
        let mut selection = Selection::new(
            SelectionType::Simple,
            CellPoint::new(Line(4), Column(0)),
            Side::Left,
        );
        selection.update(CellPoint::new(Line(5), Column(39)), Side::Right);
        grid.selection = Some(selection);
    }
    pane.refresh();
    for (row, (a, b)) in first.iter().zip(&pane.rows).enumerate() {
        assert_eq!(Rc::ptr_eq(a, b), !(4..=5).contains(&row), "row {row}");
    }
    let incremental = (pane.hashes.clone(), pane.screen_text(), pane.cursor);

    // A full rebuild draws the same rows and cursor.
    pane.hashes.clear();
    pane.refresh();
    assert_eq!(
        (pane.hashes.clone(), pane.screen_text(), pane.cursor),
        incremental
    );
    assert_ne!(pane.hashes, hashes);
}

#[test]
fn larger_font_shrinks_grid() {
    let (mut pane, _) = pane_with_sink();
    pane.layout(800., 600., 1.);
    let size = |pane: &TermPane| {
        let size = pane.terminal.as_ref().unwrap().size;
        (size.cols, size.rows)
    };
    let before = size(&pane);
    let font = pane.settings.size;
    // The headless fallback face can round two sizes to the same cell width, so
    // this grows four points instead of one.
    pane.apply_font_size(font + 4.);
    let after = size(&pane);
    assert!(after.0 < before.0, "cols {before:?} -> {after:?}");
    assert!(after.1 < before.1, "rows {before:?} -> {after:?}");
    let grid = pane.terminal.as_ref().unwrap().grid.lock();
    assert_eq!(grid.columns(), usize::from(after.0));
    assert_eq!(grid.screen_lines(), usize::from(after.1));
}

#[test]
fn a_tab_is_named_by_its_folder_or_command() {
    for (title, name) in [
        ("deploy@web-1: /srv/shop", Some("shop")),
        ("deploy@web-1:~/projects/", Some("projects")),
        ("deploy@web-1:~", Some("~")),
        ("/", Some("/")),
        ("tail -f error.log", Some("tail -f error.log")),
        ("make: *** all", Some("make: *** all")),
        ("deploy@web-1", None),
        (" ", None),
    ] {
        assert_eq!(tab_name(title).as_deref(), name, "{title}");
    }
}
