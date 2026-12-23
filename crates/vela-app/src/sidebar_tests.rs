//! The server list on Rune's headless runtime: its groups, its search and
//! moving servers in both row styles.

use std::{path::Path, time::Instant};

use rune::{Key, Mods, Runtime};
use vela_core::{ConnectCancel, config, settings::ServerListStyle};

use crate::{
    App,
    sidebar::{self, SEARCH, row_key, select_key},
    tests::{focus, frames, press, rect, runtime, server, settle},
    workspace::Connection,
};

#[cfg(unix)]
use crate::workspace::Event;

const ALT: Mods = Mods {
    alt: true,
    ..Mods::NONE
};

/// `p` and `q` pinned, `a`, `b` and `c` not.
fn list(dir: &Path) -> Runtime<App> {
    let servers = [
        ("p", "Papa", true),
        ("q", "Quebec", true),
        ("a", "Alpha", false),
        ("b", "Bravo", false),
        ("c", "Charlie", false),
    ];
    let servers = servers.map(|(id, name, pinned)| server(id, name, pinned));
    let mut rt = runtime(dir, servers.to_vec());
    frames(&mut rt, 60);
    rt
}

fn open(rt: &mut Runtime<App>, id: &'static str) {
    rt.update(move |s, _| {
        let connecting = Connection::Connecting {
            attempt: 1,
            cancel: ConnectCancel::new(),
            since: Instant::now(),
        };
        s.ws.connections.insert(id.into(), connecting);
    });
    frames(rt, 60);
}

/// The ids of the rows on screen, from top to bottom.
fn rows(rt: &Runtime<App>) -> Vec<String> {
    let mut rows: Vec<(f32, String)> = rt
        .elements()
        .iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| {
            let id = e.key.as_deref()?.strip_prefix("server-row/")?;
            (!id.contains('/')).then(|| (e.rect[1], id.to_owned()))
        })
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows.into_iter().map(|(_, id)| id).collect()
}

fn saved(rt: &mut Runtime<App>, dir: &Path) -> Vec<String> {
    settle(rt, |app| !app.ws.saving);
    let servers = config::load(dir).unwrap();
    servers.into_iter().map(|server| server.id).collect()
}

fn drag(rt: &mut Runtime<App>, id: &str, dy: f32) {
    let (x, y) = rt.find(&select_key(id)).unwrap();
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    for step in 1..=10 {
        rt.pointer_move(x, y + dy * step as f32 / 10.);
        frames(rt, 1);
    }
    rt.pointer_up(x, y + dy);
    frames(rt, 2);
}

#[test]
fn an_open_server_goes_to_open_and_returns_to_its_place() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = list(dir.path());
    assert!(rt.find("sidebar/header/Open").is_none());
    open(&mut rt, "c");
    open(&mut rt, "p");
    // In the saved order, whichever opened first.
    assert_eq!(rows(&rt), ["p", "c", "q", "a", "b"]);
    assert!(rt.find("sidebar/header/Open").is_some());
    rt.update(|s, _| s.ws.connections.clear());
    frames(&mut rt, 60);
    assert_eq!(rows(&rt), ["p", "q", "a", "b", "c"]);
}

/// A double click on a row opens it. The next click there has to find the
/// same row.
#[test]
fn no_row_moves_while_the_pointer_is_over_the_list() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = list(dir.path());
    let (x, y) = rt.find(&select_key("b")).unwrap();
    rt.pointer_move(x, y);
    frames(&mut rt, 2);
    open(&mut rt, "b");
    assert_eq!(rt.find(&select_key("b")), Some((x, y)));
    rt.pointer_move(700., 300.);
    frames(&mut rt, 60);
    assert_eq!(rows(&rt), ["b", "p", "q", "a", "c"]);
    // Nor when one closes.
    rt.pointer_move(x, y);
    frames(&mut rt, 2);
    rt.update(|s, _| s.ws.connections.clear());
    frames(&mut rt, 60);
    assert_eq!(rows(&rt), ["b", "p", "q", "a", "c"]);
    // Leaving the window counts too.
    rt.pointer_leave();
    frames(&mut rt, 60);
    assert_eq!(rows(&rt), ["p", "q", "a", "b", "c"]);
    rt.pointer_move(x, y);
    frames(&mut rt, 2);
    open(&mut rt, "b");
    assert_eq!(rows(&rt), ["p", "q", "a", "b", "c"]);
    // Hiding the sidebar forgets it.
    rt.update(|s, _| s.ws.toggle_sidebar());
    frames(&mut rt, 60);
    rt.pointer_move(700., 300.);
    rt.update(|s, _| s.ws.toggle_sidebar());
    frames(&mut rt, 60);
    assert_eq!(rows(&rt), ["b", "p", "q", "a", "c"]);
}

#[test]
fn the_search_finds_selects_with_the_arrows_and_opens_with_return() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = list(dir.path());
    focus(&mut rt, SEARCH);
    press(&mut rt, Key::Text("br".into()), Mods::NONE);
    assert_eq!(rows(&rt), ["b"]);
    let selected = |rt: &Runtime<App>| rt.state.ws.selected.clone().unwrap();
    assert_eq!(selected(&rt), "p");
    press(&mut rt, Key::Text("zz".into()), Mods::NONE);
    assert!(rows(&rt).is_empty() && rt.find("sidebar/no-match").is_some());
    press(&mut rt, Key::Enter, Mods::NONE);
    assert_eq!(selected(&rt), "p");
    press(&mut rt, Key::Escape, Mods::NONE);
    assert_eq!(rows(&rt).len(), 5);
    assert_eq!(rt.focused_key().as_deref(), Some(SEARCH));

    press(&mut rt, Key::Text("ana@".into()), Mods::NONE);
    press(&mut rt, Key::Down, Mods::NONE);
    press(&mut rt, Key::Down, Mods::NONE);
    assert_eq!(selected(&rt), "q");
    assert_eq!(rt.focused_key(), Some(select_key("q")));
    press(&mut rt, Key::Up, Mods::NONE);
    press(&mut rt, Key::Up, Mods::NONE);
    assert_eq!(rt.focused_key().as_deref(), Some(SEARCH));

    press(&mut rt, Key::Escape, Mods::NONE);
    press(&mut rt, Key::Text("charl".into()), Mods::NONE);
    press(&mut rt, Key::Enter, Mods::NONE);
    assert_eq!(selected(&rt), "c");
    assert_eq!(rt.focused_key(), Some(select_key("c")));
    assert_eq!(rows(&rt).len(), 5);
}

#[test]
fn servers_move_by_drag_and_by_keyboard_in_both_row_styles() {
    for style in [ServerListStyle::Detailed, ServerListStyle::Compact] {
        let dir = tempfile::tempdir().unwrap();
        let mut rt = list(dir.path());
        rt.update(move |s, _| s.ws.settings.server_list = style);
        frames(&mut rt, 30);
        let height = sidebar::row_h(style);
        assert_eq!(rect(&rt, &row_key("a"))[3], height);

        drag(&mut rt, "a", 1.2 * height);
        assert_eq!(saved(&mut rt, dir.path()), ["p", "q", "b", "a", "c"]);
        focus(&mut rt, &select_key("a"));
        press(&mut rt, Key::Down, ALT);
        assert_eq!(saved(&mut rt, dir.path()), ["p", "q", "b", "c", "a"]);
        // The group's end, and then back up.
        press(&mut rt, Key::Down, ALT);
        press(&mut rt, Key::Up, ALT);
        assert_eq!(saved(&mut rt, dir.path()), ["p", "q", "b", "a", "c"]);
        assert_eq!(rt.focused_key(), Some(select_key("a")));

        // Past a server that is in Open, whose place stays.
        rt.pointer_move(700., 300.);
        open(&mut rt, "a");
        focus(&mut rt, &select_key("b"));
        press(&mut rt, Key::Down, ALT);
        assert_eq!(saved(&mut rt, dir.path()), ["p", "q", "a", "c", "b"]);
    }
}

#[test]
fn open_servers_and_search_results_do_not_move() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = list(dir.path());
    open(&mut rt, "a");
    let order = ["p", "q", "a", "b", "c"];
    drag(&mut rt, "a", 120.);
    focus(&mut rt, &select_key("a"));
    press(&mut rt, Key::Down, ALT);
    assert_eq!(saved(&mut rt, dir.path()), order);
    rt.update(|s, _| s.ws.server_list.search.replace_text("ana"));
    frames(&mut rt, 2);
    drag(&mut rt, "b", 60.);
    focus(&mut rt, &select_key("b"));
    press(&mut rt, Key::Down, ALT);
    assert_eq!(saved(&mut rt, dir.path()), order);
}

#[cfg(unix)]
#[test]
fn a_server_that_connects_leaves_the_focus_in_the_search() {
    let Some(sftp) = crate::test_support::SftpServer::start() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let mut rt = list(dir.path());
    open(&mut rt, "p");
    for searching in [true, false] {
        let at = if searching {
            SEARCH.to_owned()
        } else {
            select_key("p")
        };
        focus(&mut rt, &at);
        open(&mut rt, "p");
        let session = sftp.session.clone();
        rt.update(move |s, tx| {
            let event = Event::Connected {
                id: "p".into(),
                attempt: 1,
                cancel: ConnectCancel::new(),
                destination: "ana@p.example".into(),
                socket: None,
                result: Ok((session, "/".into())),
            };
            s.ws.apply(event, tx);
        });
        frames(&mut rt, 3);
        assert_eq!(rt.focused_key().as_deref() == Some(&*at), searching);
    }
}
