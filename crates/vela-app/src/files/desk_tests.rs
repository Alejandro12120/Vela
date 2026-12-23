//! The left pane while its server comes and goes: it is the same pane before,
//! during and after a connection, and without one nothing reaches a server.

use std::{
    fs,
    path::{Path, PathBuf},
    time::Instant,
};

use rune::{Key, Mods, Runtime, Tx};
use vela_core::ConnectCancel;

use super::DESK;
use crate::{
    App,
    files::{
        Files, Pane,
        tree::{Navigation, Selection},
    },
    test_support::SftpServer,
    tests::{frames, press, runtime, secondary, server, settle},
    workspace::{Connection, Event},
};

struct Fixture {
    rt: Runtime<App>,
    dir: tempfile::TempDir,
    sftp: Vec<SftpServer>,
}

impl Fixture {
    /// Three saved servers, none connected, with Alpha selected. The desk is in
    /// `local`, which has a folder and 60 files.
    fn new() -> Option<Self> {
        let dir = tempfile::tempdir().unwrap();
        for name in ["config", "local/sub", "remote"] {
            fs::create_dir_all(dir.path().join(name)).unwrap();
        }
        for index in 0..60 {
            fs::write(dir.path().join(format!("local/{index:02}.txt")), "text").unwrap();
        }
        let servers = [("a", "Alpha"), ("b", "Bravo"), ("c", "Charlie")]
            .map(|(id, name)| server(id, name, false))
            .to_vec();
        let mut rt = runtime(&dir.path().join("config"), servers);
        let local = dir.path().join("local");
        rt.update(move |s, _| {
            s.ws.desk = None;
            s.ws.selected = Some("a".into());
            assert!(s.ws.ensure_desk(Some(local)));
        });
        settle(&mut rt, |app| listed(desk(app)));
        // Skips without the system's `sftp-server`.
        let sftp = vec![SftpServer::start()?];
        Some(Self { rt, dir, sftp })
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn connecting(&mut self, id: &'static str) {
        self.rt.update(move |s, tx| {
            tx.animated();
            s.ws.connections.insert(
                id.into(),
                Connection::Connecting {
                    attempt: 7,
                    cancel: ConnectCancel::new(),
                    since: Instant::now() - crate::workspace::CONNECT_CANCEL_DELAY,
                },
            );
        });
        frames(&mut self.rt, 3);
    }

    /// The connection opens, through what the workspace does with its result.
    fn connected(&mut self, id: &'static str) {
        self.sftp.push(SftpServer::start().unwrap());
        let session = self.sftp.last().unwrap().session.clone();
        let remote = self.path("remote");
        self.rt.update(move |s, tx| {
            tx.animated();
            let event = Event::Connected {
                id: id.into(),
                attempt: 7,
                cancel: ConnectCancel::new(),
                destination: String::new(),
                socket: None,
                result: Ok((session, remote)),
            };
            s.ws.apply(event, tx);
            // Its first frame has the toolbar of the width it is about to get.
            let pane = files(s, id).remote.as_ref().unwrap();
            assert!(pane.width >= crate::files::view::WIDE, "{}", pane.width);
        });
        frames(&mut self.rt, 3);
        settle(&mut self.rt, move |app| {
            files(app, id).remote.as_ref().is_some_and(listed)
        });
    }

    fn connect(&mut self, id: &'static str) {
        self.connecting(id);
        self.connected(id);
    }

    fn disconnect(&mut self, id: &'static str) {
        self.rt.update(move |s, tx| {
            tx.animated();
            s.ws.disconnect(id);
        });
        frames(&mut self.rt, 3);
        settle(&mut self.rt, move |app| {
            !app.ws.connections.contains_key(id)
        });
    }

    /// The server goes away on its own.
    fn lose(&mut self, id: &'static str) {
        let Some(Connection::Connected { session, .. }) = self.rt.state.ws.connections.get(id)
        else {
            panic!("{id} isn't connected");
        };
        let session = session.clone();
        crate::worker::block_on(session.disconnect()).unwrap();
        settle(&mut self.rt, move |app| {
            matches!(app.ws.connections.get(id), Some(Connection::Error(_)))
        });
    }

    fn select(&mut self, id: &'static str) {
        self.rt.update(move |s, _| s.ws.select(id));
        frames(&mut self.rt, 3);
    }

    fn update(&mut self, f: impl FnOnce(&mut Pane, &mut Tx) + 'static) {
        self.rt.update(move |s, tx| {
            f(s.ws.page_files_mut().unwrap().left_mut(), tx);
            s.ws.dispatch_files(tx);
        });
        frames(&mut self.rt, 2);
    }

    fn select_row(&mut self, name: &'static str) {
        self.update(move |pane, tx| {
            let index = row(pane, name);
            pane.click_row(index, Selection::Single, 1, tx);
        });
    }

    /// The pane on the left of the page.
    fn left(&self) -> &Pane {
        self.rt.state.ws.page_files().unwrap().1.left()
    }

    /// What must be the same for the pane to be the same: its element too, so
    /// that nothing fades or loses its scroll.
    fn seen(&self) -> (u64, PathBuf, u64, f32, Vec<PathBuf>, String) {
        let pane = self.left();
        let lists: Vec<_> = self
            .rt
            .elements()
            .into_iter()
            .filter(|e| e.key.as_deref() == Some(&pane.list_key()))
            .collect();
        let [list] = lists.as_slice() else {
            panic!("{} lists on the left", lists.len());
        };
        assert!(!list.exiting && list.opacity == 1., "{list:?}");
        (
            pane.id,
            pane.root().to_owned(),
            pane.tree_revision,
            pane.scroll_y,
            pane.tree.selected_paths().to_vec(),
            list.path.clone(),
        )
    }

    fn shows(&self, key: &str) -> bool {
        self.rt.find(key).is_some()
    }
}

fn desk(app: &App) -> &Pane {
    app.ws.desk.as_ref().unwrap().left()
}

fn files<'a>(app: &'a App, id: &str) -> &'a Files {
    match app.ws.connections.get(id) {
        Some(Connection::Connected { files, .. }) => files,
        _ => panic!("{id} isn't connected"),
    }
}

fn listed(pane: &Pane) -> bool {
    pane.location.is_none() && pane.tree.rows.iter().all(|row| row.entry().is_some())
}

fn row(pane: &Pane, name: &str) -> usize {
    pane.tree
        .rows
        .iter()
        .position(|row| row.entry().is_some_and(|entry| entry.name == name))
        .unwrap_or_else(|| panic!("no row {name}"))
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn the_left_pane_is_the_same_through_a_connection() {
    let Some(mut f) = Fixture::new() else { return };
    f.select_row("30.txt");
    f.rt.set_wheel_glide(false);
    let (x, y) = f.rt.find(&f.left().list_key()).unwrap();
    f.rt.wheel(x, y, -200.);
    frames(&mut f.rt, 3);
    let seen = f.seen();
    assert!(seen.3 > 0. && !seen.4.is_empty(), "{seen:?}");
    f.connecting("a");
    assert_eq!(f.seen(), seen, "connecting");
    f.connected("a");
    assert!(f.rt.state.ws.desk.is_none());
    assert_eq!(f.seen(), seen, "connected");
    f.disconnect("a");
    assert_eq!(f.seen(), seen, "disconnected");
    f.select("b");
    assert_eq!(f.seen(), seen, "another server that isn't connected");
    f.connect("b");
    assert_eq!(f.seen(), seen, "connected to the other one");
    f.lose("b");
    assert_eq!(f.seen(), seen, "after the connection is lost");
    assert!(f.shows("error"));
}

#[test]
fn typing_in_the_left_pane_goes_on_through_a_connection() {
    let Some(mut f) = Fixture::new() else { return };
    let typed = |f: &mut Fixture, text: &str| {
        press(&mut f.rt, Key::Text(text.into()), Mods::NONE);
    };
    // A name, with the connection opening and closing under it.
    f.select_row("30.txt");
    f.update(|pane, tx| pane.start_selected_rename(tx));
    let rename = f.left().rename_key();
    typed(&mut f, "n");
    f.connect("a");
    typed(&mut f, "e");
    f.lose("a");
    typed(&mut f, "w");
    assert_eq!(f.rt.focused_key(), Some(rename));
    assert_eq!(f.left().rename.as_ref().unwrap().input.text, "new.txt");
    press(&mut f.rt, Key::Enter, Mods::NONE);
    let renamed = f.path("local/new.txt");
    settle(&mut f.rt, move |_| renamed.exists());
    // A path, and then the filter.
    let path = f.left().path_key();
    let focus = path.clone();
    f.rt.update(move |_, tx| tx.focus(focus, false));
    frames(&mut f.rt, 2);
    f.connect("a");
    assert_eq!(f.rt.focused_key(), Some(path));
    let list = f.left().list_key();
    let focus = list.clone();
    f.rt.update(move |_, tx| tx.focus(focus, false));
    frames(&mut f.rt, 2);
    typed(&mut f, "1");
    f.disconnect("a");
    typed(&mut f, "2");
    assert_eq!(f.left().tree.filter().unwrap().text(), "12");
    assert_eq!(f.rt.focused_key(), Some(list));
}

#[test]
fn tab_goes_from_the_files_to_what_can_be_done_about_the_server() {
    let Some(mut f) = Fixture::new() else { return };
    f.select_row("30.txt");
    f.connecting("a");
    press(&mut f.rt, Key::Tab, Mods::NONE);
    assert_eq!(f.rt.focused_key().as_deref(), Some("cancel-connect/7"));
    // Its button goes, and the files have the focus, as after any connection.
    f.connected("a");
    assert_eq!(f.rt.focused_key().as_deref(), Some("pane-left/list"));
    f.lose("a");
    f.select_row("30.txt");
    press(&mut f.rt, Key::Tab, Mods::NONE);
    assert_eq!(f.rt.focused_key().as_deref(), Some("connect"));
}

#[test]
fn nothing_is_copied_without_a_connection() {
    let Some(mut f) = Fixture::new() else { return };
    let copy = |f: &Fixture| {
        f.shows("pane-left/copy-other")
            || f.rt
                .elements()
                .iter()
                .any(|e| e.text.as_deref().is_some_and(|t| t.starts_with("Copy to")))
    };
    for connecting in [false, true] {
        if connecting {
            f.connecting("a");
        }
        f.select_row("30.txt");
        assert!(!copy(&f));
        press(&mut f.rt, Key::Function(5), Mods::NONE);
        f.update(|pane, tx| pane.open_menu(None, 300., 200., tx));
        assert!(f.left().menu.is_some() && !copy(&f));
        press(&mut f.rt, Key::Escape, Mods::NONE);
        let source = f.path("local/30.txt");
        f.rt.update(move |s, _| {
            let files = s.ws.page_files_mut().unwrap();
            files.copy_between(files.local.id, vec![source], None);
        });
        frames(&mut f.rt, 2);
        assert!(f.rt.state.ws.queue.rows.is_empty());
    }
    // The selection has somewhere to go once there is a server.
    f.connected("a");
    assert!(f.shows("pane-left/copy-other"));
}

#[test]
fn a_cut_follows_its_files_and_not_the_connection() {
    let _clipboard = crate::files::pane::tests::clipboard();
    let Some(mut f) = Fixture::new() else { return };
    let chord = |f: &mut Fixture, key: char| press(&mut f.rt, Key::Command(key), secondary());
    // Cut on this computer before connecting, and pasted there after.
    f.select_row("30.txt");
    chord(&mut f, 'x');
    f.connect("a");
    f.select_row("sub");
    chord(&mut f, 'v');
    let moved = f.path("local/sub/30.txt");
    settle(&mut f.rt, move |_| moved.exists());
    assert!(!f.path("local/30.txt").exists());
    assert!(names(&f.path("remote")).is_empty());
    // Cut on the server, whose connection then ends: it is forgotten, so the
    // paste that follows takes nothing.
    fs::write(f.path("remote/theirs.txt"), "theirs").unwrap();
    f.rt.update(|s, _| {
        let files = s.ws.page_files_mut().unwrap();
        files.remote.as_mut().unwrap().refresh();
    });
    settle(&mut f.rt, |app| {
        let pane = files(app, "a").remote.as_ref().unwrap();
        listed(pane) && pane.tree.rows.len() == 1
    });
    f.rt.update(|s, tx| {
        let pane = s.ws.page_files_mut().unwrap().remote.as_mut().unwrap();
        pane.click_row(0, Selection::Single, 1, tx);
        s.ws.dispatch_files(tx);
    });
    frames(&mut f.rt, 2);
    chord(&mut f, 'x');
    assert!(f.rt.state.ws.finder.borrow().cut_paths().is_some());
    f.disconnect("a");
    assert!(f.rt.state.ws.finder.borrow().cut_paths().is_none());
    let before = names(&f.path("local"));
    f.select_row("31.txt");
    chord(&mut f, 'v');
    frames(&mut f.rt, 5);
    assert_eq!(names(&f.path("local")), before);
    assert_eq!(names(&f.path("remote")), ["theirs.txt"]);
    assert!(f.rt.state.ws.queue.rows.is_empty());
}

#[test]
fn servers_never_share_a_pane() {
    let Some(mut f) = Fixture::new() else { return };
    f.connect("a");
    let first = f.left().id;
    f.select("b");
    settle(&mut f.rt, |app| listed(desk(app)));
    let desk_id = f.left().id;
    assert_ne!(desk_id, first, "Alpha keeps its own");
    assert_eq!(f.left().root(), f.path("local"), "the desk starts there");
    // What happens on the desk stays there.
    let sub = f.path("local/sub");
    f.update(move |pane, tx| pane.open(sub, Navigation::Open, tx));
    settle(&mut f.rt, |app| listed(desk(app)));
    assert_eq!(f.left().root(), f.path("local/sub"));
    f.select("a");
    assert_eq!((f.left().id, f.left().root()), (first, &*f.path("local")));
    // Bravo connects while Alpha is on screen: the desk isn't its to take.
    f.connect("b");
    assert_eq!(f.left().id, first);
    let second = files(&f.rt.state, "b").local.id;
    assert!(second != first && second != desk_id);
    f.select("c");
    assert_eq!(f.left().id, desk_id);
    // Alpha goes while another page is shown: that page stays.
    f.disconnect("a");
    assert_eq!(f.left().id, desk_id);
    f.connect("c");
    assert_eq!(f.left().id, desk_id);
    assert!(f.rt.state.ws.desk.is_none());
    let ids: Vec<_> = f.rt.state.ws.all_files().map(|(_, f)| f.local.id).collect();
    assert_eq!(ids.len(), 2);
    assert!(ids.contains(&second) && ids.contains(&desk_id));
}

#[test]
fn the_desk_can_show_an_open_server_until_it_closes() {
    let Some(mut f) = Fixture::new() else { return };
    f.connect("b");
    let local = f.left().id;
    let choose = |f: &mut Fixture, id: Option<&'static str>| {
        let desk = f.left().id;
        f.rt.update(move |s, tx| {
            s.ws.toggle_source_menu(desk, tx);
            assert_eq!(s.ws.left_menu.as_deref(), Some(DESK));
            s.ws.choose_left(id.map(str::to_owned), tx);
        });
        frames(&mut f.rt, 2);
    };
    // One that isn't open is never connected from here.
    choose(&mut f, Some("c"));
    assert_eq!(f.left().id, local);
    assert!(!f.rt.state.ws.connections.contains_key("c"));
    choose(&mut f, Some("b"));
    settle(&mut f.rt, |app| listed(desk(app)));
    let shown = f.left().id;
    assert_eq!(f.left().server_id.as_deref(), Some("b"));
    // It stays as Alpha connects, and is Alpha's choice from then on.
    f.connect("a");
    assert_eq!(f.left().id, shown);
    assert_eq!(f.rt.state.ws.left_sources["a"], "b");
    f.disconnect("a");
    assert_eq!(f.left().id, shown);
    f.lose("b");
    assert_eq!(f.left().id, local);
    assert!(f.rt.state.ws.queue.rows.is_empty());
}

#[test]
fn a_window_without_servers_lists_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = runtime(dir.path(), Vec::new());
    frames(&mut rt, 5);
    assert!(rt.state.ws.desk.is_none());
}
