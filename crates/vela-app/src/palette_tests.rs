//! Go to (Ctrl+K): what it finds, where the keys and the focus go, and when it
//! stays closed.

use std::{
    path::Path,
    time::{Duration, Instant},
};

use rune::{Key, Mods, Runtime};
use vela_core::{askpass, config::Server};
use vela_mcp::executor::ApprovalPreview;
use vela_mcp_host::broker::{Answer, Approval, Broker};

use crate::{
    App,
    components::session_switch::SessionView,
    dialogs,
    files::Files,
    mcp::{live::APPROVAL, tests::private_dir},
    palette::{Action, FIELD, Go},
    sidebar,
    test_support::{SftpServer, connected},
    tests::{frames, press, runtime, secondary, server, settle},
    workspace::{Connection, Dialog},
};

struct Fixture {
    rt: Runtime<App>,
    _sftp: SftpServer,
    _dir: tempfile::TempDir,
}

/// `a` connected to `root` on its Files view, and `more` closed servers.
fn open(root: &Path, more: Vec<Server>) -> Option<Fixture> {
    let sftp = SftpServer::start()?;
    let dir = private_dir();
    std::fs::write(
        dir.path().join("mcp.toml"),
        "version = 2\nenabled = true\n[servers.a]\navailability = \"connected_only\"\nprofile_id = \"supervised\"\n",
    )
    .unwrap();
    let mut servers = vec![server("a", "Alpha", false)];
    servers.extend(more);
    let mut rt = runtime(dir.path(), servers);
    let session = sftp.session.clone();
    let root = root.to_owned();
    rt.update(move |s: &mut App, tx| {
        let files = s.ws.new_files("a", "Alpha", session.clone(), root);
        let connection = connected(&session, SessionView::Files, files);
        s.ws.connections.insert("a".into(), connection);
        s.ws.focus_session(tx);
    });
    settle(&mut rt, |app| {
        files(app)
            .remote
            .as_ref()
            .unwrap()
            .tree
            .loaded_entries()
            .next()
            .is_some()
    });
    Some(Fixture {
        rt,
        _sftp: sftp,
        _dir: dir,
    })
}

fn files(app: &App) -> &Files {
    match app.ws.connections.get("a") {
        Some(Connection::Connected { files, .. }) => files,
        _ => panic!("not connected"),
    }
}

fn root(names: &[&str]) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    for name in names {
        std::fs::write(root.path().join(name), "x").unwrap();
    }
    root
}

fn shortcut(rt: &mut Runtime<App>) {
    press(rt, Key::Command('k'), secondary());
}

fn key(rt: &mut Runtime<App>, key: Key) {
    press(rt, key, Mods::NONE);
}

fn search(rt: &mut Runtime<App>, text: &str) {
    shortcut(rt);
    assert_eq!(rt.focused_key().as_deref(), Some(FIELD));
    key(rt, Key::Text(text.into()));
}

fn found(rt: &Runtime<App>) -> Vec<String> {
    let palette = rt.state.ws.palette.as_ref().expect("Go to is closed");
    palette.results.iter().map(|f| f.label.clone()).collect()
}

fn request(broker: &Broker) -> tokio::sync::oneshot::Receiver<Answer> {
    let preview = ApprovalPreview {
        server_id: "a".into(),
        operation: "fs_write".into(),
        paths: vec!["/etc/hosts".into()],
        ..Default::default()
    };
    broker
        .preview_approval(Approval {
            id: 0,
            agent: "Test agent".into(),
            server: "Alpha".into(),
            deadline: Instant::now() + Duration::from_secs(180),
            rollback: true,
            preview,
        })
        .1
}

fn is_open(rt: &Runtime<App>) -> bool {
    rt.state.ws.palette.is_some()
}

#[test]
fn escape_gives_the_focus_back() {
    let root = root(&["one.txt"]);
    let Some(mut f) = open(root.path(), Vec::new()) else {
        return;
    };
    let before = f.rt.focused_key();
    assert!(before.is_some());
    shortcut(&mut f.rt);
    assert!(is_open(&f.rt));
    key(&mut f.rt, Key::Escape);
    assert!(!is_open(&f.rt));
    assert_eq!(f.rt.focused_key(), before);
    // The shortcut closes it too.
    shortcut(&mut f.rt);
    shortcut(&mut f.rt);
    assert!(!is_open(&f.rt));
    assert_eq!(f.rt.focused_key(), before);
}

#[test]
fn a_server_is_chosen_with_the_arrows() {
    let root = root(&["one.txt"]);
    let more = vec![server("w1", "Web 1", false), server("w2", "Web 2", false)];
    let Some(mut f) = open(root.path(), more) else {
        return;
    };
    search(&mut f.rt, "web");
    assert_eq!(found(&f.rt)[..2], ["Web 1", "Web 2"]);
    key(&mut f.rt, Key::Down);
    key(&mut f.rt, Key::Enter);
    assert!(!is_open(&f.rt));
    assert_eq!(f.rt.state.ws.selected.as_deref(), Some("w2"));
    let row = sidebar::select_key("w2");
    assert_eq!(f.rt.focused_key().as_deref(), Some(&*row));
    // Back to the open one, whose session takes the focus.
    search(&mut f.rt, "alpha");
    key(&mut f.rt, Key::Enter);
    assert_eq!(f.rt.state.ws.selected.as_deref(), Some("a"));
    assert_ne!(
        f.rt.focused_key().as_deref(),
        Some(&*sidebar::select_key("a"))
    );
}

#[test]
fn a_listed_file_is_shown_in_its_pane() {
    let root = root(&["notes.md", "nginx.conf", "other.txt"]);
    let Some(mut f) = open(root.path(), Vec::new()) else {
        return;
    };
    search(&mut f.rt, "nginx");
    assert_eq!(found(&f.rt), ["nginx.conf"]);
    key(&mut f.rt, Key::Enter);
    let pane = files(&f.rt.state).remote.as_ref().unwrap();
    let list = pane.list_key();
    let row = pane.tree.cursor_index().map(|at| &pane.tree.rows[at]);
    assert_eq!(&**row.unwrap().path(), root.path().join("nginx.conf"));
    assert_eq!(f.rt.focused_key(), Some(list));
    // The server on screen is no place to go.
    search(&mut f.rt, "alpha");
    let actions = ["Disconnect Alpha", "Edit Alpha…", "MCP Access for Alpha…"];
    assert_eq!(found(&f.rt), actions);
    key(&mut f.rt, Key::Escape);
    search(&mut f.rt, "nowhere");
    assert!(found(&f.rt).is_empty());
    assert!(f.rt.find("palette/no-files").is_some());
}

#[test]
fn a_file_listed_meanwhile_is_found() {
    let root = root(&["one.txt"]);
    let Some(mut f) = open(root.path(), Vec::new()) else {
        return;
    };
    search(&mut f.rt, "late");
    assert!(found(&f.rt).is_empty());
    std::fs::write(root.path().join("late.txt"), "x").unwrap();
    f.rt.update(|s: &mut App, _| {
        let Some(Connection::Connected { files, .. }) = s.ws.connections.get_mut("a") else {
            return;
        };
        files.remote.as_mut().unwrap().refresh();
    });
    settle(&mut f.rt, |app| {
        let palette = app.ws.palette.as_ref().unwrap();
        palette.results.iter().any(|f| f.label == "late.txt")
    });
}

#[test]
fn a_search_stays_short_with_many_files_and_servers() {
    let names: Vec<_> = (0..5000).map(|n| format!("file-{n:04}.log")).collect();
    let root = root(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let more = (0..200)
        .map(|n| server(&format!("s{n}"), &format!("Server {n}"), false))
        .collect();
    let Some(mut f) = open(root.path(), more) else {
        return;
    };
    search(&mut f.rt, "499");
    let start = Instant::now();
    f.rt.state.ws.refresh_palette();
    // About a millisecond, unoptimized.
    assert!(start.elapsed() < Duration::from_millis(100));
    let results = found(&f.rt);
    assert!(results.len() < 30, "{results:?}");
    assert!(results.contains(&"file-0499.log".to_owned()));
}

#[test]
fn an_action_does_what_its_button_does() {
    let root = root(&["one.txt"]);
    let Some(mut f) = open(root.path(), Vec::new()) else {
        return;
    };
    let before = f.rt.focused_key();
    search(&mut f.rt, "add server");
    assert_eq!(found(&f.rt), ["Add Server…"]);
    key(&mut f.rt, Key::Enter);
    assert!(!is_open(&f.rt));
    assert!(matches!(f.rt.state.ws.dialog, Some(Dialog::Form(_))));
    // Closing the form leaves the focus where it was before all this.
    key(&mut f.rt, Key::Escape);
    assert!(f.rt.state.ws.dialog.is_none());
    assert_eq!(f.rt.focused_key(), before);
    search(&mut f.rt, "hide sidebar");
    key(&mut f.rt, Key::Enter);
    assert!(!f.rt.state.ws.sidebar_visible);
    assert_eq!(f.rt.focused_key(), before);
    search(&mut f.rt, "disconnect");
    key(&mut f.rt, Key::Enter);
    assert!(!matches!(
        f.rt.state.ws.connections.get("a"),
        Some(Connection::Connected { .. })
    ));
}

#[test]
fn it_stays_closed_over_what_waits_for_an_answer() {
    let root = root(&["one.txt"]);
    let Some(mut f) = open(root.path(), Vec::new()) else {
        return;
    };
    f.rt.update(|s: &mut App, tx| s.ws.open_form(None, tx));
    frames(&mut f.rt, 2);
    shortcut(&mut f.rt);
    assert!(!is_open(&f.rt), "over a dialog");
    key(&mut f.rt, Key::Escape);
    f.rt.update(|s: &mut App, tx| s.ws.open_settings(tx));
    frames(&mut f.rt, 2);
    shortcut(&mut f.rt);
    assert!(!is_open(&f.rt), "over Settings");
    f.rt.update(|s: &mut App, tx| s.ws.close_settings(tx));
    frames(&mut f.rt, 2);

    let broker = f.rt.state.ws.mcp_live.broker.clone();
    let _reply = request(&broker);
    f.rt.update(|_, _| {});
    frames(&mut f.rt, 2);
    shortcut(&mut f.rt);
    assert!(!is_open(&f.rt), "over an approval");
    assert_eq!(broker.state().pending().len(), 1);
}

#[test]
fn an_approval_over_it_gets_none_of_its_keys() {
    let root = root(&["one.txt"]);
    let Some(mut f) = open(root.path(), Vec::new()) else {
        return;
    };
    shortcut(&mut f.rt);
    let broker = f.rt.state.ws.mcp_live.broker.clone();
    let mut reply = request(&broker);
    f.rt.update(|_, _| {});
    frames(&mut f.rt, 2);
    f.rt.state.ws.mcp_live.expire_guard();
    assert!(f.rt.find(APPROVAL).is_some());
    assert_eq!(f.rt.focused_key().as_deref(), Some(FIELD));
    key(&mut f.rt, Key::Text("hide sidebar".into()));
    key(&mut f.rt, Key::Enter);
    assert!(!f.rt.state.ws.sidebar_visible, "the action ran");
    assert!(reply.try_recv().is_err(), "nobody answered the request");
}

/// The request is drawn over Go to, and closing it leaves the request alone.
#[test]
fn an_approval_that_arrives_over_it_shows_and_waits() {
    let root = root(&["one.txt"]);
    let Some(mut f) = open(root.path(), Vec::new()) else {
        return;
    };
    let before = f.rt.focused_key();
    shortcut(&mut f.rt);
    let broker = f.rt.state.ws.mcp_live.broker.clone();
    let mut reply = request(&broker);
    f.rt.update(|_, _| {});
    frames(&mut f.rt, 30);
    let elements = f.rt.elements();
    let place = |key: &str| {
        let shown = |e: &rune::ElementInfo| e.key.as_deref() == Some(key) && e.opacity > 0.99;
        elements.iter().position(shown)
    };
    assert!(place(APPROVAL).unwrap() > place(FIELD).unwrap());
    f.rt.state.ws.mcp_live.expire_guard();
    for typed in [Key::Tab, Key::Text(" ".into()), Key::Down, Key::Tab] {
        key(&mut f.rt, typed);
        assert_eq!(f.rt.focused_key().as_deref(), Some(FIELD));
    }
    key(&mut f.rt, Key::Escape);
    assert!(!is_open(&f.rt));
    assert_eq!(f.rt.focused_key(), before);
    key(&mut f.rt, Key::Enter);
    assert!(f.rt.find(APPROVAL).is_some());
    assert!(reply.try_recv().is_err(), "nobody answered the request");
}

#[test]
fn a_terminal_keeps_ctrl_k() {
    let root = root(&["one.txt"]);
    let Some(mut f) = open(root.path(), Vec::new()) else {
        return;
    };
    let sink = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let tab_sink = sink.clone();
    f.rt.update(move |s: &mut App, tx| {
        let id = s.ws.add_terminal("a").unwrap();
        let pane = s.ws.terminal_mut("a", id).unwrap();
        let mut terminal =
            vela_terminal::Terminal::new(&pane.settings, vela_terminal::GridSize::INITIAL);
        terminal.sink = Some(tab_sink);
        pane.attach(terminal);
        s.ws.switch_session_view(SessionView::Terminal, tx);
    });
    frames(&mut f.rt, 3);
    let terminal = f.rt.focused_key();
    assert_eq!(terminal.as_deref(), Some("terminal/1"));
    let shift = Mods {
        shift: true,
        ..secondary()
    };
    if cfg!(target_os = "macos") {
        shortcut(&mut f.rt);
    } else {
        shortcut(&mut f.rt);
        assert!(!is_open(&f.rt));
        assert_eq!(*sink.lock().unwrap(), b"\x0b");
        sink.lock().unwrap().clear();
        press(&mut f.rt, Key::Command('k'), shift);
    }
    assert!(is_open(&f.rt));
    // What is typed stays out of the shell.
    key(&mut f.rt, Key::Text("ls".into()));
    assert!(sink.lock().unwrap().is_empty());
    key(&mut f.rt, Key::Escape);
    assert_eq!(f.rt.focused_key(), terminal);
}

#[test]
fn an_ssh_question_waits_for_it_to_close() {
    let root = root(&["one.txt"]);
    let Some(mut f) = open(root.path(), Vec::new()) else {
        return;
    };
    shortcut(&mut f.rt);
    let request = askpass::Request::fake("ana@a.example", "Password:", askpass::Kind::Secret);
    f.rt.update(|s: &mut App, tx| {
        s.ws.prompts.push_back(request);
        s.ws.show_next_prompt(tx);
    });
    frames(&mut f.rt, 2);
    assert!(f.rt.state.ws.dialog.is_none());
    key(&mut f.rt, Key::Escape);
    assert!(matches!(f.rt.state.ws.dialog, Some(Dialog::Prompt(_))));
    assert_eq!(f.rt.focused_key().as_deref(), Some(dialogs::PROMPT_INPUT));
}

#[test]
fn only_the_actions_that_fit_are_offered() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = runtime(dir.path(), vec![server("a", "Alpha", false)]);
    shortcut(&mut rt);
    let offered = |rt: &Runtime<App>, action| {
        let palette = rt.state.ws.palette.as_ref().unwrap();
        palette.results.iter().any(|f| f.go == Go::Action(action))
    };
    assert!(offered(&rt, Action::AddServer) && offered(&rt, Action::Settings));
    assert!(!offered(&rt, Action::NewTerminal) && !offered(&rt, Action::Disconnect));
}
