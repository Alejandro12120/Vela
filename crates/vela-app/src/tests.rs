//! Headless tests of the workspace on Rune's runtime: the sidebar, the row
//! menu, reordering, the server form, the connection states, dialogs, the
//! updater and quitting.

use std::{
    path::Path,
    time::{Duration, Instant},
};

use rune::{Env, Key, KeyEvent, Mods, QuitCleanupStatus, QuitReason, Runtime};
use vela_core::{
    Auth, ConnectCancel, Error, askpass,
    config::{self, Server},
};

use crate::{
    App, dialogs, form, sidebar,
    theme::Appearance,
    workspace::{Connection, Dialog, UpdateState, Workspace, fake_release},
};

/// A row of two lines and the gap below it.
const ROW_H: f32 = 48.;
/// The top of the first row, below its group's header.
const FIRST_ROW: f32 = sidebar::LIST_TOP + 24.;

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
    runtime_sized(dir, servers, 1100.)
}

pub(crate) fn runtime_sized(dir: &Path, servers: Vec<Server>, width: f32) -> Runtime<App> {
    config::save(dir, servers.clone()).unwrap();
    crate::dev::TEST_CONFIG.with(|config| *config.borrow_mut() = Some(dir.to_owned()));
    let app = App::with_workspace(
        Appearance::load(None).0,
        Workspace::with_servers(dir.to_owned(), servers),
    );
    let mut rt = crate::app(app).headless_runtime(
        (width, 700.),
        Env {
            system_dark: false,
            scale: 1.,
        },
    );
    rt.enable_key_warnings();
    rt.frame(0.);
    // The startup load lands the same servers and then reads mcp.toml. Later
    // it would change the window in the middle of a test.
    settle(&mut rt, |app| {
        !app.ws.loading && app.ws.mcp.snapshot.is_some()
    });
    rt
}

pub(crate) fn rect(rt: &Runtime<App>, key: &str) -> [f32; 4] {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
        .unwrap_or_else(|| panic!("no element {key}"))
        .rect
}

/// Runs frames. A child that comes or goes before others without a key makes
/// Rune take these for new ones and leave copies of the old behind.
#[track_caller]
pub(crate) fn frames(rt: &mut Runtime<App>, n: usize) {
    for _ in 0..n {
        rt.frame(1. / 60.);
        let warnings = rt.key_warnings().unwrap_or_default();
        assert!(warnings.is_empty(), "{warnings:#?}");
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

pub(crate) fn press(rt: &mut Runtime<App>, key: Key, mods: Mods) {
    rt.key(KeyEvent { key, mods });
    frames(rt, 2);
}

/// The modifier of the workspace's shortcuts: Cmd on macOS, Ctrl elsewhere.
pub(crate) fn secondary() -> Mods {
    Mods {
        ctrl: !cfg!(target_os = "macos"),
        cmd: true,
        ..Mods::NONE
    }
}

pub(crate) fn focus(rt: &mut Runtime<App>, key: &str) {
    let key = key.to_owned();
    rt.update(move |_, tx| tx.focus(key, true));
    frames(rt, 2);
}

pub(crate) fn click_at(rt: &mut Runtime<App>, (x, y): (f32, f32)) {
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    frames(rt, 2);
}

fn key(rt: &mut Runtime<App>, key: Key) {
    press(rt, key, Mods::NONE);
}

/// Opens a server's menu as the mouse does.
pub(crate) fn right_click(rt: &mut Runtime<App>, id: &str) {
    let (x, y) = rt.find(&sidebar::select_key(id)).unwrap();
    rt.window_secondary_down(x, y);
    rt.window_secondary_up(x, y);
    frames(rt, 3);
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

/// Rune paints the first frame on the CPU, without waiting for the GPU, only
/// when nothing in it needs the GPU. One such element delays the first launch
/// by the time it takes to compile the shaders, close to a second.
#[test]
fn the_first_frame_does_not_wait_for_the_gpu() {
    let needs_gpu = |rt: &Runtime<App>| {
        let size = (1100, 700);
        rune::render::cpu_boot::Scene::new(
            &rt.instances,
            &rt.text.atlas,
            &rt.images,
            size,
            rt.clear_color(),
        )
        .srgb_blend(true)
        .needs_gpu()
    };
    for servers in [vec![], vec![server("a", "Alpha", true)]] {
        let dir = tempfile::tempdir().unwrap();
        config::save(dir.path(), servers).unwrap();
        crate::dev::TEST_CONFIG.with(|config| *config.borrow_mut() = Some(dir.path().to_owned()));
        let app = App::with_workspace(
            Appearance::load(None).0,
            Workspace::with_servers(dir.path().to_owned(), vec![]),
        );
        let mut rt = crate::app(app).headless_runtime((1100., 700.), Env::default());
        rt.frame(0.);
        assert!(!rt.instances.is_empty());
        assert_eq!(needs_gpu(&rt), None, "while the servers load");
        settle(&mut rt, |app| !app.ws.loading);
        assert_eq!(needs_gpu(&rt), None, "with the servers loaded");
    }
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
    // No title above the list.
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
    assert!(rt.find("sidebar/header/Pinned").is_some());
}

#[test]
fn right_click_opens_the_row_menu_and_escape_closes_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = three(dir.path());
    let selected = rt.state.ws.selected.clone();
    assert_ne!(selected.as_deref(), Some("c"));
    right_click(&mut rt, "c");
    assert_eq!(
        rt.state.ws.row_menu.as_ref().map(|menu| menu.id.as_str()),
        Some("c")
    );
    assert_eq!(rt.state.ws.selected, selected);
    assert!(rt.find(crate::server_menu::KEY).is_some());
    for label in ["Connect", "Pin", "Edit Server…", "Duplicate…", "Delete…"] {
        assert!(rt.find_by_role("menuitem", label).is_ok(), "{label}");
    }
    key(&mut rt, Key::Escape);
    assert!(rt.state.ws.row_menu.is_none());
    assert_eq!(rt.state.ws.selected, selected);
}

/// The Menu key and Shift+F10 open the menu of the focused row.
#[test]
fn the_keyboard_opens_the_row_menu_and_returns_to_the_row() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = three(dir.path());
    rt.click(&sidebar::select_key("b"));
    let row = sidebar::select_key("c");
    let focus = row.clone();
    rt.update(move |_, tx| tx.focus(focus, true));
    frames(&mut rt, 2);
    let shift = Mods {
        shift: true,
        ..Mods::NONE
    };
    for (open, mods) in [(Key::ContextMenu, Mods::NONE), (Key::Function(10), shift)] {
        press(&mut rt, open, mods);
        frames(&mut rt, 30);
        let menu = rt.state.ws.row_menu.as_ref().map(|menu| menu.id.as_str());
        assert_eq!(menu, Some("c"));
        key(&mut rt, Key::Escape);
        assert_eq!(rt.focused_key(), Some(row.clone()));
        assert_eq!(rt.state.ws.selected.as_deref(), Some("b"));
    }
}

#[test]
fn the_row_menu_opens_delete_and_removes_the_server() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = three(dir.path());
    right_click(&mut rt, "b");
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
        rt.pointer_move(x, y + rows * ROW_H * step as f32 / steps as f32);
        frames(rt, 1);
    }
    (x, y + rows * ROW_H)
}

#[test]
fn a_dropped_card_takes_the_slot_under_its_centre_and_saves() {
    for (id, rows, slot, order) in [
        ("a", 1.6, 2, ["b", "c", "a", "d"]),
        ("b", 0.3, 1, ["a", "b", "c", "d"]),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let servers = ["a", "b", "c", "d"].map(|id| server(id, id, false));
        let mut rt = runtime(dir.path(), servers.to_vec());
        let (x, y) = drag_rows(&mut rt, id, rows);
        let reorder = rt.state.ws.reorder.as_ref().expect("dragging");
        assert_eq!(reorder.target.index, slot, "{id} by {rows} rows");
        rt.pointer_up(x, y);
        settle(&mut rt, |app| !app.ws.saving && app.ws.reorder.is_none());
        assert_eq!(ids(&rt.state.ws.servers), order, "{id} by {rows} rows");
        assert_eq!(ids(&config::load(dir.path()).unwrap()), order);
    }
}

/// How far a server's row is drawn from the top of the list.
fn row_y(rt: &Runtime<App>, id: &str) -> f32 {
    rect(rt, &sidebar::row_key(id))[1] - FIRST_ROW
}

/// Moves the pointer as a mouse does, several times per frame. The last move
/// of a frame rarely changes the slot.
fn glide(rt: &mut Runtime<App>, x: f32, from: f32, to: f32, steps: usize) {
    for step in 1..=steps {
        for part in [0.6, 0.8, 1.] {
            let at = (step as f32 - 1. + part) / steps as f32;
            rt.pointer_move(x, from + (to - from) * at);
        }
        rt.frame(1. / 60.);
    }
}

fn pressed_row(dir: &Path) -> (Runtime<App>, f32, f32) {
    let mut rt = runtime(
        dir,
        ["a", "b", "c", "d"]
            .map(|id| server(id, id, false))
            .to_vec(),
    );
    frames(&mut rt, 60);
    let (x, y) = rt.find(&sidebar::select_key("a")).unwrap();
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.frame(1. / 60.);
    (rt, x, y)
}

#[test]
fn a_passed_card_and_a_dropped_one_overshoot_and_settle_within_half_a_second() {
    let dir = tempfile::tempdir().unwrap();
    let (mut rt, x, y) = pressed_row(dir.path());
    let top = row_y(&rt, "a");
    glide(&mut rt, x, y, y + 40., 6);
    let mut passed = Vec::new();
    for _ in 0..30 {
        rt.frame(1. / 60.);
        passed.push(row_y(&rt, "b"));
        assert_eq!(row_y(&rt, "a"), top + 40., "the pointer rests");
    }
    rt.pointer_up(x, y + 40.);
    rt.frame(1. / 60.);
    let mut dropped = Vec::new();
    for _ in 0..30 {
        rt.frame(1. / 60.);
        dropped.push(row_y(&rt, "a"));
    }
    // "b" moved up to the first slot, "a" down to the second.
    let up: Vec<f32> = passed.iter().map(|at| at - top).collect();
    let down: Vec<f32> = dropped.iter().map(|at| top + ROW_H - at).collect();
    for (name, left, past) in [("passed", up, 3.), ("dropped", down, 0.3)] {
        assert!(left[0] > 2., "{name} jumped: {left:?}");
        let low = left.iter().copied().fold(0., f32::min);
        assert!((-7. ..=-past).contains(&low), "{name} overshoot: {left:?}");
        assert!(left.last().unwrap().abs() < 0.5, "{name} settles: {left:?}");
    }
}

#[test]
fn a_dragged_card_stays_under_the_pointer() {
    let dir = tempfile::tempdir().unwrap();
    let (mut rt, x, y) = pressed_row(dir.path());
    let raised = rt.state.ws.appearance.current(false, false).raised;
    let top = row_y(&rt, "a");
    for (step, offset) in [5., 30., 80., 120., 60., 95., 20.].into_iter().enumerate() {
        rt.pointer_move(x, y + offset - 3.);
        rt.pointer_move(x, y + offset);
        rt.frame(1. / 60.);
        assert_eq!(row_y(&rt, "a"), top + offset, "move {step}");
        // Opaque from the first frame, over the cards it passes.
        let elements = rt.elements();
        let card = elements
            .iter()
            .find(|e| e.key.as_deref() == Some(&*sidebar::select_key("a")));
        assert_eq!(card.unwrap().fill, raised, "move {step}");
    }
}

#[test]
fn a_card_called_back_midway_turns_without_a_jerk() {
    let dir = tempfile::tempdir().unwrap();
    let (mut rt, x, y) = pressed_row(dir.path());
    let home = row_y(&rt, "b");
    glide(&mut rt, x, y, y + 40., 4);
    let mut at = vec![row_y(&rt, "b")];
    let step = |rt: &mut Runtime<App>, at: &mut Vec<f32>| {
        rt.frame(1. / 60.);
        at.push(row_y(rt, "b"));
    };
    for _ in 0..3 {
        step(&mut rt, &mut at);
    }
    let before = at[at.len() - 1] - at[at.len() - 2];
    assert!(before < -2., "still on its way up: {at:?}");
    rt.pointer_move(x, y + 10.);
    for _ in 0..40 {
        step(&mut rt, &mut at);
    }
    let speed: Vec<f32> = at.windows(2).map(|pair| pair[1] - pair[0]).collect();
    // It keeps the speed it had and turns gradually, so one frame changes it
    // by no more than the spring can: about 7 px over a whole row.
    for pair in speed.windows(2) {
        assert!((pair[1] - pair[0]).abs() < 8., "{speed:?}");
    }
    let turn = speed[3];
    assert!(turn < before / 3., "it stopped dead: {speed:?}");
    assert_eq!(*at.last().unwrap(), home, "and goes home");
}

#[test]
fn reduce_motion_moves_the_other_cards_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let (mut rt, x, y) = pressed_row(dir.path());
    rt.set_system_reduced_motion(true);
    let (a, b) = (row_y(&rt, "a"), row_y(&rt, "b"));
    glide(&mut rt, x, y, y + 40., 4);
    assert_eq!(row_y(&rt, "b"), a);
    rt.pointer_up(x, y + 40.);
    rt.frame(1. / 60.);
    assert_eq!(row_y(&rt, "a"), b);
}

/// The pin button's place against the glyphs of the card's two lines.
#[track_caller]
fn assert_text_clears_the_pin(rt: &Runtime<App>, id: &str, when: &str) -> Vec<[f32; 4]> {
    let elements = rt.elements();
    let pin = rect(rt, &sidebar::pin_key(id));
    let row = elements
        .iter()
        .find(|e| e.key.as_deref() == Some(&*sidebar::row_key(id)))
        .unwrap();
    let texts: Vec<[f32; 4]> = elements
        .iter()
        .filter(|e| e.text.is_some() && !e.exiting && e.path.starts_with(&row.path))
        .map(|e| {
            let width = e.text_size.map_or(e.rect[2], |size| size[0].max(e.rect[2]));
            [e.rect[0], e.rect[1], width, e.rect[3]]
        })
        .collect();
    assert_eq!(texts.len(), 2, "{when}");
    for text in &texts {
        assert!(
            text[0] + text[2] <= pin[0],
            "{when}: {text:?} under {pin:?}"
        );
    }
    texts
}

#[test]
fn a_cards_text_ends_before_the_pin_button_and_never_moves() {
    let dir = tempfile::tempdir().unwrap();
    let long = "A server with quite a long name for this narrow list";
    let mut servers = vec![
        server("p", long, true),
        server("a", long, false),
        server("b", "Bravo", false),
    ];
    for server in &mut servers {
        server.user = "administrator".into();
        server.host = "analytics.internal.example.org".into();
    }
    let mut rt = runtime(dir.path(), servers);
    let rt = &mut rt;
    frames(rt, 60);
    for id in ["p", "a", "b"] {
        rt.pointer_move(900., 600.);
        frames(rt, 30);
        let rest = assert_text_clears_the_pin(rt, id, "at rest");
        let still = |rt: &Runtime<App>, when: &str| {
            assert_eq!(
                assert_text_clears_the_pin(rt, id, when),
                rest,
                "{id} {when}"
            );
        };
        let (x, y) = rt.find(&sidebar::select_key(id)).unwrap();
        rt.pointer_move(x, y);
        for _ in 0..12 {
            rt.frame(1. / 60.);
            still(rt, "hovered");
        }
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        for _ in 0..12 {
            rt.frame(1. / 60.);
            still(rt, "selected");
        }
        rt.pointer_move(900., 600.);
        frames(rt, 12);
        still(rt, "selected without the pointer");
        rt.update(move |_, tx| tx.focus(sidebar::pin_key(id), true));
        frames(rt, 12);
        still(rt, "focused");
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.frame(1. / 60.);
        rt.pointer_move(x, y + 6.);
        rt.frame(1. / 60.);
        assert!(rt.state.ws.reorder.is_some());
        assert_text_clears_the_pin(rt, id, "dragged");
        key(rt, Key::Escape);
        rt.pointer_up(x, y + 6.);
        frames(rt, 60);
        still(rt, "dropped");
    }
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
    // The focused field keeps its accent (here danger) border after a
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
    right_click(&mut rt, "a");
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

/// mcp.toml may be read while the menu is open. With MCP off its item would
/// go, and the press on "Duplicate…" would reach "Delete…".
#[test]
fn an_open_row_menu_keeps_its_items_while_mcp_loads() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = three(dir.path());
    let snapshot = rt.state.ws.mcp.snapshot.take().unwrap();
    assert!(!snapshot.config.enabled);
    right_click(&mut rt, "a");
    frames(&mut rt, 30);
    let [x, y, w, h] = rt.find_by_role("menuitem", "Duplicate…").unwrap().rect;
    rt.pointer_down(x + w / 2., y + h / 2.);
    let loaded = crate::mcp::Event::Loaded(Ok(snapshot));
    let inbox = &rt.state.ws.inbox;
    inbox.push(crate::workspace::Event::Mcp(Box::new(loaded)));
    frames(&mut rt, 2);
    assert!(rt.state.ws.mcp.snapshot.is_some());
    assert!(rt.find_by_role("menuitem", "MCP Access…").is_ok());
    rt.pointer_up(x + w / 2., y + h / 2.);
    frames(&mut rt, 2);
    assert!(matches!(&rt.state.ws.dialog, Some(Dialog::Form(form)) if form.id.is_none()));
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

/// Frames until the cleanup thread has answered.
fn settle_quit(rt: &mut Runtime<App>) {
    let start = Instant::now();
    while rt.quit_cleanup_status() == QuitCleanupStatus::Waiting {
        assert!(start.elapsed() < Duration::from_secs(5), "timed out");
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(1. / 1000.);
    }
}

#[test]
fn quitting_closes_everything_once_and_says_so() {
    let (_dir, mut rt) = with_connection(Connection::Disconnecting);
    push_prompt(&mut rt, "alpha");
    assert!(rt.state.ws.dialog.is_some());
    rt.request_quit(QuitReason::User);
    assert!(rt.state.ws.quitting);
    assert!(rt.state.ws.connections.is_empty());
    assert!(rt.state.ws.dialog.is_none() && rt.state.ws.prompts.is_empty());
    rt.frame(1. / 60.);
    assert!(rt.find("quitting").is_some());
    assert!(rt.find("workspace").is_none());
    settle_quit(&mut rt);
    assert_eq!(rt.quit_cleanup_status(), QuitCleanupStatus::Completed);
    // The cleanup took what was left to close, and nothing starts over.
    assert!(rt.state.ws.take_shutdown().is_none());
    rt.state.ws.begin_quit();
    assert!(rt.state.ws.take_shutdown().is_none());
}

#[cfg(not(target_os = "macos"))]
#[test]
fn ctrl_q_quits_even_from_a_field_in_a_dialog() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = three(dir.path());
    rt.click("sidebar/add");
    frames(&mut rt, 3);
    assert!(matches!(rt.state.ws.dialog, Some(Dialog::Form(_))));
    press(&mut rt, Key::Command('q'), secondary());
    assert_eq!(rt.shell_request, Some(rune::Shell::Quit));
}

/// Rune's Window menu would close the window, and with it Vela.
#[cfg(target_os = "macos")]
#[test]
fn command_w_outside_a_terminal_keeps_the_window() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = three(dir.path());
    press(&mut rt, Key::Command('w'), secondary());
    assert!(rt.shell_request.is_none() && !rt.state.ws.quitting);
}

#[test]
fn a_server_with_open_edits_keeps_its_destination() {
    const MESSAGE: &str =
        "Close this server's edits before changing its destination or removing it.";
    let dir = tempfile::tempdir().unwrap();
    let mut rt = three(dir.path());
    let edited = rt.state.ws.servers[0].clone();
    rt.state.ws.edits.open_for_test(&edited);
    rt.update(|s, tx| s.ws.open_dialog(Dialog::Delete("a".into()), tx));
    frames(&mut rt, 30);
    rt.click(dialogs::CONFIRM);
    frames(&mut rt, 2);
    assert!(rt.state.ws.dialog.is_none() && !rt.state.ws.saving);
    assert_eq!(rt.state.ws.config_error, Some(MESSAGE));
    assert_eq!(ids(&config::load(dir.path()).unwrap()), ["a", "b", "c"]);

    // A new address is refused in the form; a new name is not.
    rt.update(|s, tx| s.ws.open_form(Some("a"), tx));
    frames(&mut rt, 3);
    let Some(Dialog::Form(form)) = &mut rt.state.ws.dialog else {
        panic!("edit form");
    };
    form.inputs[form::Field::Name as usize] = rune::TextEdit::new("Renamed");
    form.inputs[form::Field::Host as usize] = rune::TextEdit::new("elsewhere.example");
    rt.click(dialogs::CONFIRM);
    frames(&mut rt, 2);
    let Some(Dialog::Form(form)) = &mut rt.state.ws.dialog else {
        panic!("the form stays open");
    };
    assert_eq!(form.message, Some(MESSAGE));
    form.inputs[form::Field::Host as usize] = rune::TextEdit::new("a.example");
    rt.click(dialogs::CONFIRM);
    settle(&mut rt, |app| app.ws.dialog.is_none() && !app.ws.saving);
    let saved = config::load(dir.path()).unwrap();
    assert_eq!(saved[0].name, "Renamed");
    assert_eq!(saved[0].host, "a.example");
}

#[test]
fn servers_holding_the_default_socket_follow_the_setting() {
    let agent = |socket: Option<&str>| Auth::Agent {
        identity_pub: "/keys/id.pub".into(),
        agent_socket: socket.map(Into::into),
    };
    let dir = tempfile::tempdir().unwrap();
    let mut servers = vec![server("a", "Alpha", false), server("b", "Bravo", false)];
    servers[0].auth = agent(Some("/run/global.sock"));
    servers[1].auth = agent(Some("/run/own.sock"));
    config::save(dir.path(), servers).unwrap();
    crate::dev::TEST_CONFIG.with(|config| *config.borrow_mut() = Some(dir.path().to_owned()));
    let settings = vela_core::settings::Settings {
        agent_socket: Some("/run/global.sock".into()),
        ..Default::default()
    };
    let app = App::with_workspace(Appearance::load(None).0, Workspace::new(None, settings));
    let mut rt = crate::app(app).headless_runtime((1100., 700.), Env::default());
    rt.frame(0.);
    settle(&mut rt, |app| !app.ws.loading);
    assert_eq!(rt.state.ws.servers[0].auth, agent(None));
    assert_eq!(rt.state.ws.servers[1].auth, agent(Some("/run/own.sock")));
    settle(&mut rt, |_| {
        config::load(dir.path()).unwrap()[0].auth == agent(None)
    });
}

#[test]
fn a_double_click_selects_between_slashes_and_spaces() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = three(dir.path());
    rt.click("sidebar/add");
    frames(&mut rt, 3);
    type_text(&mut rt, "web-1.example backup");
    let key = form::input_key(form::Field::Name);
    let [x, y, _, h] = rect(&rt, &key);
    for _ in 0..2 {
        rt.pointer_down(x + 14., y + h / 2.);
        rt.pointer_up(x + 14., y + h / 2.);
        rt.frame(1. / 60.);
    }
    let Some(Dialog::Form(form)) = &rt.state.ws.dialog else {
        panic!("form");
    };
    assert_eq!(form.inputs[form::Field::Name as usize].range(), (0, 13));

    // A third click takes the whole field.
    rt.pointer_down(x + 14., y + h / 2.);
    rt.pointer_up(x + 14., y + h / 2.);
    rt.frame(1. / 60.);
    let Some(Dialog::Form(form)) = &rt.state.ws.dialog else {
        panic!("form");
    };
    assert_eq!(form.inputs[form::Field::Name as usize].range(), (0, 20));
}

#[test]
fn scrolling_the_server_list_dismisses_its_row_menu() {
    let dir = tempfile::tempdir().unwrap();
    let servers = (0..40)
        .map(|n| server(&format!("s{n}"), &format!("Server {n}"), false))
        .collect();
    let mut rt = runtime(dir.path(), servers);
    right_click(&mut rt, "s1");
    let (x, y) = rt.find(&sidebar::select_key("s1")).unwrap();
    assert!(rt.state.ws.row_menu.is_some());
    rt.wheel(x, y, -60.);
    frames(&mut rt, 3);
    assert!(rt.state.ws.row_menu.is_none());
}

/// Rune still fades under Reduce Motion, so the overlays must not.
#[test]
fn reduce_motion_opens_and_closes_overlays_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = three(dir.path());
    rt.set_system_reduced_motion(true);
    frames(&mut rt, 30);
    let shown = |rt: &Runtime<App>, part: &str| -> Vec<f32> {
        rt.elements()
            .into_iter()
            .filter(|e| e.path.contains(part))
            .map(|e| e.opacity)
            .collect()
    };
    let check = |rt: &mut Runtime<App>, part: &str, close: fn(&mut Runtime<App>)| {
        frames(rt, 2);
        let open = shown(rt, part);
        assert!(
            !open.is_empty() && open.iter().all(|o| *o == 1.),
            "{part}: {open:?}"
        );
        close(rt);
        frames(rt, 2);
        assert_eq!(shown(rt, part), Vec::<f32>::new(), "{part} stays");
    };
    let escape = |rt: &mut Runtime<App>| press(rt, Key::Escape, Mods::NONE);
    right_click(&mut rt, "b");
    check(&mut rt, crate::server_menu::KEY, escape);
    rt.click("sidebar/add");
    check(&mut rt, "%2Fbackdrop", escape);
    press(&mut rt, Key::Command(','), secondary());
    check(&mut rt, "settings%2F", escape);
}

/// macOS draws the title bar in the view: every column and overlay starts
/// below it.
#[test]
fn the_title_bar_moves_the_workspace_and_its_overlays_down() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = three(dir.path());
    let row = sidebar::row_key("a");
    let before = rect(&rt, &row)[1];
    let identity = rect(&rt, "main")[1];
    assert!(rt.find("titlebar").is_none());
    crate::dev::TEST_TITLEBAR.set(Some(32.));
    rt.update(|_, _| ());
    frames(&mut rt, 2);
    assert_eq!(rect(&rt, "titlebar"), [0., 0., 1100., 32.]);
    assert_eq!(rect(&rt, &row)[1], before + 32.);
    assert_eq!(rect(&rt, "main")[1], identity + 32.);
    rt.update(|s, tx| s.ws.open_settings(tx));
    frames(&mut rt, 60);
    let backdrop = rect(&rt, "settings/backdrop");
    assert_eq!(backdrop, [0., 32., 1100., 668.]);
    // What dims the window goes on over the title bar.
    assert_eq!(rect(&rt, "over-titlebar"), rect(&rt, "titlebar"));
    let panel = rect(&rt, crate::settings::PANEL);
    assert!(panel[1] >= 32. && panel[1] + panel[3] <= 700.);
    crate::dev::TEST_TITLEBAR.set(None);
}

#[test]
fn cancelling_a_connection_clears_its_attempts_and_prompt() {
    let cancel = ConnectCancel::new();
    let watched = cancel.clone();
    let (_dir, mut rt) = with_connection(Connection::Connecting {
        attempt: 3,
        cancel,
        since: Instant::now(),
    });
    let destination = rt.state.ws.servers[0].connection_spec().destination();
    rt.state.ws.password_attempts.insert(destination.clone(), 2);
    push_prompt(&mut rt, &destination);
    assert!(matches!(rt.state.ws.dialog, Some(Dialog::Prompt(_))));
    rt.update(|s, tx| s.ws.cancel_connect("a", tx));
    frames(&mut rt, 2);
    assert!(watched.is_cancelled());
    let ws = &rt.state.ws;
    assert!(ws.connections.is_empty() && ws.password_attempts.is_empty());
    assert!(ws.prompts.is_empty() && ws.dialog.is_none());
}

#[test]
fn crossing_the_divider_changes_the_group_and_saves_the_pin() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = runtime(
        dir.path(),
        vec![
            server("a", "Alpha", true),
            server("b", "Bravo", true),
            server("c", "Charlie", false),
            server("d", "Delta", false),
        ],
    );
    let (x, y) = drag_rows(&mut rt, "b", 1.2);
    let target = rt.state.ws.reorder.as_ref().unwrap().target;
    assert!(!target.pinned);
    rt.pointer_up(x, y);
    settle(&mut rt, |app| !app.ws.saving && app.ws.reorder.is_none());
    let pins = |servers: &[Server]| {
        servers
            .iter()
            .map(|server| (server.id.clone(), server.pinned))
            .collect::<Vec<_>>()
    };
    let saved = config::load(dir.path()).unwrap();
    assert_eq!(pins(&saved), pins(&rt.state.ws.servers));
    assert!(
        saved
            .iter()
            .any(|server| server.id == "b" && !server.pinned)
    );
    assert!(saved[0].id == "a" && saved[0].pinned);
}

#[test]
fn without_pinned_servers_the_heading_takes_a_dropped_card() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = three(dir.path());
    let (x, y) = rt.find(&sidebar::select_key("b")).unwrap();
    let (_, top) = rt.find("sidebar/heading").unwrap();
    rt.pointer_down(x, y);
    frames(&mut rt, 1);
    for step in 1..=12 {
        rt.pointer_move(x, y + (top - y) * step as f32 / 12.);
        frames(&mut rt, 1);
    }
    let target = rt.state.ws.reorder.as_ref().unwrap().target;
    assert!(target.pinned && target.index == 0);
    assert!(rt.find("sidebar/heading-zone").is_some());
    rt.pointer_up(x, top);
    settle(&mut rt, |app| !app.ws.saving && app.ws.reorder.is_none());
    let saved = config::load(dir.path()).unwrap();
    assert!(saved[0].id == "b" && saved[0].pinned);
}

#[test]
fn the_updater_button_names_every_state() {
    let release = fake_release();
    let plain = |version: &str, is_downgrade| vela_core::updater::ReleaseInfo {
        version: version.into(),
        is_downgrade,
        changelog: None,
        ..release.clone()
    };
    let available = |release| UpdateState::Available {
        release,
        error: None,
    };
    for (state, expected, notes) in [
        (UpdateState::Idle, "Check for updates", false),
        (UpdateState::Checking, "Checking for updates…", false),
        (available(release.clone()), "Download update · v0.2.0", true),
        (
            available(plain("0.2.0", false)),
            "Download update · v0.2.0",
            false,
        ),
        (
            available(plain("0.1.3", true)),
            "Return to the latest stable version · v0.1.3",
            false,
        ),
        (
            UpdateState::Installing {
                release: release.clone(),
                progress: 0.45,
            },
            "Installing update… 45%",
            false,
        ),
    ] {
        let (label, details) = sidebar::update_tooltip(&state);
        assert_eq!(label, expected);
        assert_eq!(!details.is_empty(), notes, "{expected}");
    }
}

#[test]
fn an_update_asks_first_and_can_be_dismissed() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = three(dir.path());
    rt.state.ws.update_state = UpdateState::Available {
        release: fake_release(),
        error: None,
    };
    for by_key in [false, true] {
        rt.update(|s, tx| s.ws.confirm_update(tx));
        frames(&mut rt, 30);
        assert!(matches!(rt.state.ws.dialog, Some(Dialog::Update)));
        if by_key {
            key(&mut rt, Key::Escape);
        } else {
            rt.click(dialogs::CANCEL);
        }
        frames(&mut rt, 30);
        assert!(rt.state.ws.dialog.is_none());
        assert!(matches!(
            rt.state.ws.update_state,
            UpdateState::Available { error: None, .. }
        ));
    }
}

#[test]
fn legacy_favorites_load_first_and_pinning_saves_version_two() {
    let entry = |id: &str, favorite: bool| {
        format!(
            "[[servers]]\nid = \"{id}\"\nname = \"{id}\"\nhost = \"{id}.example\"\nport = 22\n\
             user = \"ana\"\nfavorite = {favorite}\n[servers.auth]\nkind = \"password\"\n"
        )
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("servers.toml");
    let old = [
        entry("zeta", true),
        entry("beta", false),
        entry("bravo", true),
    ]
    .join("\n");
    std::fs::write(&path, format!("version = 1\n\n{old}")).unwrap();
    crate::dev::TEST_CONFIG.with(|config| *config.borrow_mut() = Some(dir.path().to_owned()));
    let app = App::with_workspace(
        Appearance::load(None).0,
        Workspace::new(None, Default::default()),
    );
    let mut rt = crate::app(app).headless_runtime((1100., 700.), Env::default());
    rt.frame(0.);
    settle(&mut rt, |app| !app.ws.loading);
    assert_eq!(ids(&rt.state.ws.servers), ["bravo", "zeta", "beta"]);
    rt.click(&sidebar::select_key("beta"));
    frames(&mut rt, 2);
    rt.click(&sidebar::pin_key("beta"));
    settle(&mut rt, |app| !app.ws.saving);
    assert!(rt.state.ws.servers.iter().all(|server| server.pinned));
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("version = 2") && text.contains("pinned"));
    assert!(!text.contains("favorite"));
}
