//! Headless tests of the F1 screens on Rune's runtime: the sidebar, the row
//! menu, reordering, the server form and the connection states, ported from
//! GPUI's workspace tests.

use std::{
    path::Path,
    time::{Duration, Instant},
};

use rune::{Env, Key, KeyEvent, Mods, Runtime};
use vela_core::{
    Auth, ConnectCancel, Error, askpass,
    config::{self, Server},
};

use crate::{
    App, dialogs, form, sidebar,
    theme::Appearance,
    workspace::{Connection, Dialog, Workspace},
};

pub(crate) fn server(id: &str, name: &str, pinned: bool) -> Server {
    Server {
        id: id.into(),
        name: name.into(),
        host: format!("{id}.example"),
        port: 22,
        user: "ana".into(),
        auth: Auth::Password,
        initial_remote_path: None,
        pinned,
        icon: None,
    }
}

pub(crate) fn runtime(dir: &Path, servers: Vec<Server>) -> Runtime<App> {
    config::save(dir, servers.clone()).unwrap();
    crate::dev::TEST_CONFIG.with(|config| *config.borrow_mut() = Some(dir.to_owned()));
    let app = App::with_workspace(
        Appearance::load(None).0,
        Workspace::with_servers(dir.to_owned(), servers),
    );
    let mut rt = rune::App::new(crate::spec())
        .with_state(app)
        .headless_runtime(
            (1100., 700.),
            Env {
                system_dark: false,
                scale: 1.,
            },
        );
    rt.frame(0.);
    // The startup load lands the same servers.
    settle(&mut rt, |app| !app.ws.loading);
    rt
}

pub(crate) fn frames(rt: &mut Runtime<App>, n: usize) {
    for _ in 0..n {
        rt.frame(1. / 60.);
    }
}

/// Runs frames until `done` holds, for results coming from worker threads.
pub(crate) fn settle(rt: &mut Runtime<App>, done: impl Fn(&App) -> bool) {
    let start = Instant::now();
    while !done(&rt.state) {
        assert!(start.elapsed() < Duration::from_secs(5), "timed out");
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(1. / 60.);
    }
    frames(rt, 2);
}

fn key(rt: &mut Runtime<App>, key: Key) {
    rt.key(KeyEvent {
        key,
        mods: Mods::NONE,
    });
    frames(rt, 2);
}

fn type_text(rt: &mut Runtime<App>, text: &str) {
    key(rt, Key::Text(text.into()));
}

fn ids(servers: &[Server]) -> Vec<&str> {
    servers.iter().map(|server| server.id.as_str()).collect()
}

fn three(dir: &Path) -> Runtime<App> {
    runtime(
        dir,
        vec![
            server("a", "Alpha", false),
            server("b", "Bravo", false),
            server("c", "Charlie", false),
        ],
    )
}

#[test]
fn a_click_selects_without_connecting_or_dragging() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = three(dir.path());
    assert_eq!(rt.state.ws.selected.as_deref(), Some("a"));
    rt.click(&sidebar::select_key("b"));
    frames(&mut rt, 2);
    assert_eq!(rt.state.ws.selected.as_deref(), Some("b"));
    assert!(rt.state.ws.connections.is_empty());
    assert!(rt.state.ws.reorder.is_none());
}

#[test]
fn rows_show_the_name_endpoint_and_the_pin_button_when_selected() {
    let dir = tempfile::tempdir().unwrap();
    let rt = three(dir.path());
    assert!(rt.find(&sidebar::row_key("c")).is_some());
    assert!(rt.find(&sidebar::pin_key("a")).is_some());
    assert!(
        rt.find_by_role("button", "Alpha, ana@a.example, Disconnected")
            .is_ok()
    );
    // No title above the list (user change b).
    assert!(rt.find_by_role("heading", "Vela").is_err());
}

#[test]
fn the_pin_button_pins_and_saves() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = three(dir.path());
    rt.click(&sidebar::select_key("b"));
    frames(&mut rt, 2);
    rt.click(&sidebar::pin_key("b"));
    settle(&mut rt, |app| !app.ws.saving);
    assert!(rt.state.ws.servers[0].pinned);
    assert_eq!(ids(&rt.state.ws.servers), ["b", "a", "c"]);
    let saved = config::load(dir.path()).unwrap();
    assert_eq!(ids(&saved), ["b", "a", "c"]);
    assert!(saved[0].pinned);
    // The pinned group now has a header.
    assert!(rt.find("sidebar/pinned-header").is_some());
}

#[test]
fn right_click_opens_the_row_menu_and_escape_closes_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = three(dir.path());
    let (x, y) = rt.find(&sidebar::select_key("c")).unwrap();
    rt.window_secondary_down(x, y);
    rt.window_secondary_up(x, y);
    frames(&mut rt, 3);
    assert_eq!(
        rt.state.ws.row_menu.as_ref().map(|menu| menu.id.as_str()),
        Some("c")
    );
    assert_eq!(rt.state.ws.selected.as_deref(), Some("c"));
    assert!(rt.find(sidebar::MENU_KEY).is_some());
    for label in ["Connect", "Pin", "Edit…", "Duplicate…", "Delete…"] {
        assert!(rt.find_by_role("menuitem", label).is_ok(), "{label}");
    }
    key(&mut rt, Key::Escape);
    assert!(rt.state.ws.row_menu.is_none());
}

#[test]
fn the_row_menu_opens_delete_and_removes_the_server() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = three(dir.path());
    let (x, y) = rt.find(&sidebar::select_key("b")).unwrap();
    rt.window_secondary_down(x, y);
    rt.window_secondary_up(x, y);
    frames(&mut rt, 3);
    rt.click_by_role("menuitem", "Delete…");
    frames(&mut rt, 2);
    assert!(matches!(rt.state.ws.dialog, Some(Dialog::Delete(ref id)) if id == "b"));
    rt.click(dialogs::CONFIRM);
    settle(&mut rt, |app| app.ws.dialog.is_none());
    assert_eq!(ids(&rt.state.ws.servers), ["a", "c"]);
    assert_eq!(ids(&config::load(dir.path()).unwrap()), ["a", "c"]);
}

#[test]
fn return_on_cancel_does_not_delete_the_server() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = three(dir.path());
    let open = |rt: &mut Runtime<App>, focus: &'static str| {
        rt.update(|s, tx| s.ws.open_dialog(Dialog::Delete("a".into()), tx));
        frames(rt, 30);
        rt.update(move |_, tx| tx.focus(focus, true));
        frames(rt, 2);
        assert_eq!(rt.focused_key().as_deref(), Some(focus));
        key(rt, Key::Enter);
        frames(rt, 30);
    };
    open(&mut rt, dialogs::CANCEL);
    assert!(rt.state.ws.dialog.is_none());
    assert_eq!(rt.state.ws.servers.len(), 3);
    open(&mut rt, dialogs::CONFIRM);
    settle(&mut rt, |app| !app.ws.saving);
    assert!(rt.state.ws.dialog.is_none());
    assert_eq!(rt.state.ws.servers.len(), 2);
}

fn drag_rows(rt: &mut Runtime<App>, id: &str, rows: f32) -> (f32, f32) {
    let (x, y) = rt.find(&sidebar::select_key(id)).unwrap();
    rt.pointer_down(x, y);
    frames(rt, 1);
    let steps = 12;
    for step in 1..=steps {
        rt.pointer_move(x, y + rows * sidebar::ROW_H * step as f32 / steps as f32);
        frames(rt, 1);
    }
    (x, y + rows * sidebar::ROW_H)
}

#[test]
fn a_card_dragged_by_one_and_six_tenths_rows_targets_two_slots_further() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = runtime(
        dir.path(),
        vec![
            server("a", "Alpha", false),
            server("b", "Bravo", false),
            server("c", "Charlie", false),
            server("d", "Delta", false),
        ],
    );
    let (x, y) = drag_rows(&mut rt, "a", 1.6);
    let reorder = rt.state.ws.reorder.as_ref().expect("dragging");
    assert_eq!(reorder.target.index, 2);
    rt.pointer_up(x, y);
    settle(&mut rt, |app| !app.ws.saving && app.ws.reorder.is_none());
    assert_eq!(ids(&rt.state.ws.servers), ["b", "c", "a", "d"]);
    assert_eq!(
        ids(&config::load(dir.path()).unwrap()),
        ["b", "c", "a", "d"]
    );
}

#[test]
fn pressing_escape_during_a_drag_cancels_without_saving() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = three(dir.path());
    let (x, y) = drag_rows(&mut rt, "a", 1.2);
    assert!(rt.state.ws.reorder.is_some());
    key(&mut rt, Key::Escape);
    rt.pointer_up(x, y);
    frames(&mut rt, 3);
    assert!(rt.state.ws.reorder.is_none());
    assert!(!rt.state.ws.saving);
    assert_eq!(ids(&rt.state.ws.servers), ["a", "b", "c"]);
}

#[test]
fn releasing_outside_the_sidebar_cancels_the_drag() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = three(dir.path());
    let (_, y) = drag_rows(&mut rt, "a", 1.2);
    rt.pointer_move(600., y);
    frames(&mut rt, 1);
    rt.pointer_up(600., y);
    frames(&mut rt, 3);
    assert!(rt.state.ws.reorder.is_none());
    assert_eq!(ids(&rt.state.ws.servers), ["a", "b", "c"]);
}

#[test]
fn the_form_reports_errors_and_focuses_the_first_invalid_field() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = three(dir.path());
    rt.click("sidebar/add");
    frames(&mut rt, 3);
    assert!(matches!(rt.state.ws.dialog, Some(Dialog::Form(_))));
    assert_eq!(
        rt.focused_key().as_deref(),
        Some(form::input_key(form::Field::Name).as_str())
    );
    rt.click(dialogs::CONFIRM);
    frames(&mut rt, 3);
    let Some(Dialog::Form(form)) = &rt.state.ws.dialog else {
        panic!("the form stays open");
    };
    let fields: Vec<_> = form.errors.iter().map(|(field, _)| *field).collect();
    assert_eq!(fields, [form::Field::Host, form::Field::User]);
    assert_eq!(form.key_error, Some("Choose a key"));
    assert_eq!(
        rt.focused_key().as_deref(),
        Some(form::input_key(form::Field::Host).as_str())
    );
    // The focused field keeps GPUI's accent (here danger) border after a
    // programmatic focus, which Rune's `focus_border` alone does not draw.
    assert_eq!(form.focused, Some(form::Field::Host as usize));
    // Escape cancels the form.
    key(&mut rt, Key::Escape);
    assert!(rt.state.ws.dialog.is_none());
}

#[test]
fn a_new_password_server_saves_with_its_icon() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = three(dir.path());
    rt.click("sidebar/add");
    frames(&mut rt, 3);
    type_text(&mut rt, "Office");
    rt.click(&form::input_key(form::Field::Host));
    frames(&mut rt, 2);
    type_text(&mut rt, "office.example");
    rt.click(&form::input_key(form::Field::User));
    frames(&mut rt, 2);
    type_text(&mut rt, "bea");
    rt.click("form-auth/1");
    frames(&mut rt, 2);
    rt.click(form::ICON_BUTTON);
    frames(&mut rt, 3);
    assert!(rt.find("form/icon-picker/database").is_some());
    rt.click("form/icon-picker/database");
    frames(&mut rt, 3);
    assert!(rt.find("form/icon-picker/database").is_none());
    rt.click(dialogs::CONFIRM);
    settle(&mut rt, |app| app.ws.dialog.is_none() && !app.ws.saving);
    let saved = config::load(dir.path()).unwrap();
    let office = saved.iter().find(|server| server.name == "Office").unwrap();
    assert_eq!(office.host, "office.example");
    assert_eq!(office.user, "bea");
    assert_eq!(office.auth, Auth::Password);
    assert_eq!(office.icon.as_deref(), Some("database"));
    assert_eq!(rt.state.ws.selected.as_deref(), Some(office.id.as_str()));
}

#[test]
fn editing_keeps_the_place_and_pin_and_duplicating_appends_a_copy() {
    let dir = tempfile::tempdir().unwrap();
    let mut servers = vec![server("a", "Alpha", true), server("b", "Bravo", false)];
    servers[0].icon = Some("router".into());
    let mut rt = runtime(dir.path(), servers);
    let (x, y) = rt.find(&sidebar::select_key("a")).unwrap();
    rt.window_secondary_down(x, y);
    rt.window_secondary_up(x, y);
    frames(&mut rt, 3);
    rt.click_by_role("menuitem", "Duplicate…");
    frames(&mut rt, 3);
    let Some(Dialog::Form(form)) = &rt.state.ws.dialog else {
        panic!("duplicate form");
    };
    assert_eq!(form.id, None);
    assert_eq!(form.value(form::Field::Name), "Alpha duplicate");
    assert_eq!(form.icon, "router");
    rt.click(dialogs::CONFIRM);
    settle(&mut rt, |app| app.ws.dialog.is_none() && !app.ws.saving);
    let saved = config::load(dir.path()).unwrap();
    assert_eq!(saved.len(), 3);
    let copy = &saved[2];
    assert_eq!(copy.name, "Alpha duplicate");
    assert_ne!(copy.id, "a");
    assert_eq!(copy.icon.as_deref(), Some("router"));
    assert!(!copy.pinned);
}

fn with_connection(connection: Connection) -> (tempfile::TempDir, Runtime<App>) {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = three(dir.path());
    rt.state.ws.connections.insert("a".into(), connection);
    // A queued event makes `poll` report the change, as a worker result would.
    rt.state.ws.inbox.push(crate::workspace::Event::Tick);
    frames(&mut rt, 3);
    (dir, rt)
}

#[test]
fn edit_server_only_appears_for_authentication_errors() {
    let (_dir, mut rt) = with_connection(Connection::Error(Error::AuthFailed {
        status: crate::workspace::exit_status_one(),
        stderr: "Permission denied".into(),
    }));
    assert!(rt.find("edit-server").is_some());
    assert!(rt.find_by_role("button", "Retry").is_ok());
    assert!(rt.find("stderr").is_none());
    rt.click("edit-server");
    frames(&mut rt, 3);
    assert!(
        matches!(&rt.state.ws.dialog, Some(Dialog::Form(form)) if form.id.as_deref() == Some("a"))
    );

    let (_dir, mut rt) = with_connection(Connection::Error(Error::ConnectFailed {
        status: None,
        stderr: "Connection refused".into(),
    }));
    assert!(rt.find("edit-server").is_none());
    assert!(!rt.state.ws.show_stderr);
    rt.click("stderr");
    frames(&mut rt, 2);
    assert!(rt.state.ws.show_stderr);
    assert!(rt.find_by_role("button", "Hide SSH Details").is_ok());
}

#[test]
fn cancel_appears_only_after_seven_seconds() {
    let (_dir, rt) = with_connection(Connection::Connecting {
        attempt: 3,
        cancel: ConnectCancel::new(),
        since: Instant::now(),
    });
    assert!(rt.find("cancel-connect/3").is_none());
    let (_dir, mut rt) = with_connection(Connection::Connecting {
        attempt: 4,
        cancel: ConnectCancel::new(),
        since: Instant::now() - crate::workspace::CONNECT_CANCEL_DELAY,
    });
    assert!(rt.find("cancel-connect/4").is_some());
    // Escape does not cancel a connection.
    key(&mut rt, Key::Escape);
    assert!(rt.state.ws.connections.contains_key("a"));
    rt.click("cancel-connect/4");
    frames(&mut rt, 2);
    assert!(!rt.state.ws.connections.contains_key("a"));
}

fn push_prompt(rt: &mut Runtime<App>, destination: &str) {
    rt.state
        .ws
        .inbox
        .push(crate::workspace::Event::Prompt(askpass::Request::fake(
            destination,
            format!("Password for '{destination}':"),
            askpass::Kind::Password,
        )));
    frames(rt, 3);
}

#[test]
fn a_second_password_prompt_for_the_same_destination_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = three(dir.path());
    push_prompt(&mut rt, "ana@a.example");
    assert!(matches!(&rt.state.ws.dialog, Some(Dialog::Prompt(prompt)) if !prompt.rejected));
    assert_eq!(rt.focused_key().as_deref(), Some(dialogs::PROMPT_INPUT));
    type_text(&mut rt, "secret");
    key(&mut rt, Key::Enter);
    assert!(rt.state.ws.dialog.is_none());
    assert_eq!(rt.state.ws.password_attempts.get("ana@a.example"), Some(&1));
    push_prompt(&mut rt, "ana@a.example");
    assert!(matches!(&rt.state.ws.dialog, Some(Dialog::Prompt(prompt)) if prompt.rejected));
    // Cancelling forgets the attempts.
    rt.click(dialogs::CANCEL);
    frames(&mut rt, 2);
    assert!(rt.state.ws.dialog.is_none());
    assert!(rt.state.ws.password_attempts.is_empty());
}

#[test]
fn ctrl_s_hides_and_shows_the_sidebar() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = three(dir.path());
    assert!(rt.find("toggle-sidebar").is_none());
    key(&mut rt, Key::Command('s'));
    frames(&mut rt, 30);
    assert!(!rt.state.ws.sidebar_visible);
    assert!(rt.find("toggle-sidebar").is_some());
    rt.click("toggle-sidebar");
    frames(&mut rt, 30);
    assert!(rt.state.ws.sidebar_visible);
    assert!(rt.find("sidebar/add").is_some());
}

#[test]
fn tab_moves_keyboard_focus_through_the_rows_and_enter_selects() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = three(dir.path());
    let mut seen = Vec::new();
    for _ in 0..8 {
        key(&mut rt, Key::Tab);
        if let Some(key) = rt.focused_key() {
            seen.push(key.to_owned());
        }
    }
    let row = sidebar::select_key("b");
    assert!(seen.contains(&row), "{seen:?}");
    while rt.focused_key().as_deref() != Some(row.as_str()) {
        key(&mut rt, Key::Tab);
    }
    key(&mut rt, Key::Enter);
    assert_eq!(rt.state.ws.selected.as_deref(), Some("b"));
}

#[test]
fn an_empty_list_offers_add_server() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = runtime(dir.path(), Vec::new());
    assert!(rt.find("sidebar/add-first").is_some());
    assert!(rt.find("sidebar/add").is_some());
    rt.click("sidebar/add-first");
    frames(&mut rt, 2);
    assert!(matches!(rt.state.ws.dialog, Some(Dialog::Form(_))));
}
