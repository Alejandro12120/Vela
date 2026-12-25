//! The Files panes on Rune's headless runtime: keyboard, cut and paste,
//! permissions and large listings. Each test connects a server over the
//! socket-pair SFTP session (skipped without the system `sftp-server`) and
//! roots the local pane at a temporary folder, so local and remote panes run
//! their real listing, rename, move and chmod paths.

use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    sync::{Mutex, MutexGuard},
};

use rune::{Mods, Runtime};
use vela_core::{permissions::Scope, settings::SortColumn};

use super::*;
use crate::files::tree::RowState;
use crate::{
    App,
    components::session_switch::SessionView,
    files::{
        finder, next_pane_id,
        permissions::PermissionsDialog,
        share::tests::{OPENED, Opened},
    },
    test_support::{SftpServer, connected},
    tests::{click_at, frames, press, right_click, runtime, secondary, server, settle},
    workspace::Connection,
};

/// The clipboard change count is process-wide, as the OS clipboard is, so
/// tests that cut or copy take turns.
static CLIPBOARD: Mutex<()> = Mutex::new(());

pub(crate) fn clipboard() -> MutexGuard<'static, ()> {
    CLIPBOARD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct Fixture {
    rt: Runtime<App>,
    _sftp: SftpServer,
    _config: tempfile::TempDir,
}

/// Server "a" connected, its local pane at `local` and its remote pane at
/// `remote`, both listed.
fn open(local: &Path, remote: &Path) -> Option<Fixture> {
    let sftp = SftpServer::start()?;
    let config = tempfile::tempdir().unwrap();
    let mut rt = runtime(config.path(), vec![server("a", "Alpha", false)]);
    let session = sftp.session.clone();
    let (local, remote) = (local.to_owned(), remote.to_owned());
    rt.update(move |s: &mut App, tx| {
        let mut files = s.ws.new_files("a", "a", session.clone(), remote);
        files.local = Pane::new(
            next_pane_id(),
            Slot::Left,
            Source::Local,
            local,
            ExpansionMemory::default(),
            files.inbox.clone(),
            files.finder.clone(),
        );
        files.local.start(None);
        files.wire();
        let connection = connected(&session, SessionView::Files, files);
        s.ws.connections.insert("a".into(), connection);
        s.ws.focus_session(tx);
    });
    settle(&mut rt, |app| {
        let files = files_of(app);
        files.local.location.is_none()
            && files.remote.as_ref().unwrap().location.is_none()
            && files
                .local
                .tree
                .rows
                .iter()
                .all(|row| row.entry().is_some())
            && files
                .remote
                .as_ref()
                .unwrap()
                .tree
                .rows
                .iter()
                .all(|row| row.entry().is_some())
    });
    Some(Fixture {
        rt,
        _sftp: sftp,
        _config: config,
    })
}

/// A local pane at `root`, with an empty remote folder beside it.
fn open_local(root: &Path) -> Option<(Fixture, tempfile::TempDir)> {
    let remote = tempfile::tempdir().unwrap();
    open(root, remote.path()).map(|fixture| (fixture, remote))
}

fn files_of(app: &App) -> &Files {
    match app.ws.connections.get("a") {
        Some(Connection::Connected { files, .. }) => files,
        _ => panic!("not connected"),
    }
}

fn left(rt: &Runtime<App>) -> &Pane {
    files_of(&rt.state).left()
}

fn right(rt: &Runtime<App>) -> &Pane {
    files_of(&rt.state).remote.as_ref().unwrap()
}

/// Runs `f` on a pane, then the workspace's handling of what it asked for.
fn update(rt: &mut Runtime<App>, left: bool, f: impl FnOnce(&mut Pane, &mut Tx) + 'static) {
    rt.update(move |s: &mut App, tx| {
        let files = s.ws.files_mut("a").unwrap();
        let pane = if left {
            files.left_mut()
        } else {
            files.remote.as_mut().unwrap()
        };
        f(pane, tx);
        s.ws.dispatch_files(tx);
    });
    frames(rt, 2);
}

fn type_text(rt: &mut Runtime<App>, text: &str) {
    press(rt, Key::Text(text.into()), Mods::NONE);
}

fn index_of(pane: &Pane, name: &str) -> usize {
    pane.tree
        .rows
        .iter()
        .position(|row| row.entry().is_some_and(|entry| entry.name == name))
        .unwrap_or_else(|| panic!("no row {name}"))
}

/// Selects the named rows, the first as a plain click.
fn select(rt: &mut Runtime<App>, left: bool, names: &[&str]) {
    let names: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
    update(rt, left, move |pane, tx| {
        for (n, name) in names.iter().enumerate() {
            let index = index_of(pane, name);
            let mode = if n == 0 {
                Selection::Single
            } else {
                Selection::Toggle
            };
            pane.click_row(index, mode, 1, tx);
        }
    });
}

fn cut_paths(rt: &Runtime<App>) -> Option<Vec<PathBuf>> {
    rt.state.ws.finder.borrow().cut_paths()
}

fn notice(rt: &Runtime<App>) -> Option<String> {
    files_of(&rt.state).transfers.notice().map(str::to_owned)
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// A folder for each pane.
fn sides() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let [local, remote] = ["local", "remote"].map(|name| dir.path().join(name));
    fs::create_dir(&local).unwrap();
    fs::create_dir(&remote).unwrap();
    (dir, local, remote)
}

fn files_in(count: usize) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for index in 0..count {
        fs::write(dir.path().join(format!("{index:03}.txt")), "").unwrap();
    }
    dir
}

// Keyboard.

#[test]
fn scrolling_the_file_list_dismisses_its_menu() {
    let dir = files_in(100);
    let Some((mut fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    update(rt, true, |pane, tx| pane.open_menu(Some(0), 200., 130., tx));
    assert!(left(rt).menu.is_some());
    let list = left(rt).list_key();
    let (x, y) = rt.find(&list).unwrap();
    // Headless frames don't advance time, so the wheel scrolls at once.
    rt.set_wheel_glide(false);
    // Rune's wheel delta is negative downwards.
    rt.wheel(x, y, -80.);
    frames(rt, 2);
    let pane = left(rt);
    assert!(pane.menu.is_none());
    assert_eq!(rt.focused_key().as_deref(), Some(list.as_str()));
    assert!(pane.scroll_y > 0., "the list scrolled ({})", pane.scroll_y);
}

#[test]
fn the_arrows_step_over_the_file_menus_lines_and_disabled_items() {
    let dir = files_in(2);
    let Some((mut fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    select(rt, true, &["000.txt", "001.txt"]);
    update(rt, true, |pane, tx| pane.open_menu(Some(0), 200., 130., tx));
    // From New Folder, past Rename, which takes one item, to the end. macOS
    // has Share… too.
    let last = 6 + usize::from(crate::files::share::OFFERED);
    for item in [1].into_iter().chain(3..=last).chain([last]) {
        press(rt, Key::Down, Mods::NONE);
        let key = crate::files::menu::item_key(left(rt).key(), item);
        assert_eq!(rt.focused_key(), Some(key));
    }
}

#[test]
fn a_press_on_a_trackpad_keeps_the_file_menu_open() {
    let dir = files_in(100);
    let Some((mut fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    update(rt, true, |pane, tx| pane.open_menu(Some(0), 200., 130., tx));
    let (x, y) = rt.find(&left(rt).list_key()).unwrap();
    // A two-finger click lands and lifts with no travel.
    rt.wheel(x, y, 0.);
    rt.wheel(x, y, 0.);
    frames(rt, 2);
    assert!(left(rt).menu.is_some(), "without travel");
    // Fingers pressing down move the list a few points back and forth.
    update(rt, true, |pane, tx| {
        for y in [3., 1., 0., 0.] {
            pane.scrolled(y, tx);
        }
    });
    assert!(left(rt).menu.is_some(), "with a few points of jitter");
    // Scrolling on past half a row still dismisses it.
    update(rt, true, |pane, tx| pane.scrolled(7., tx));
    assert!(left(rt).menu.is_none(), "half a row further");
}

#[test]
fn enter_commits_inline_rename() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "contenido").unwrap();
    let Some((mut fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    update(rt, true, |pane, tx| pane.dev_state("rename", tx));
    let rename = left(rt).rename_key();
    assert_eq!(rt.focused_key().as_deref(), Some(rename.as_str()));
    type_text(rt, "b");
    press(rt, Key::Enter, Mods::NONE);
    let path = dir.path().join("b.txt");
    settle(rt, move |_| path.exists());
    assert!(!dir.path().join("a.txt").exists());
    assert_eq!(fs::read(dir.path().join("b.txt")).unwrap(), b"contenido");
}

/// A right click in the sidebar only opens a menu: a name and a path being
/// typed go on when it closes. Leaving the name for a dialog commits it.
#[test]
fn a_servers_menu_keeps_what_is_being_typed() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "contenido").unwrap();
    let Some((mut fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    rt.update(|s, _| s.ws.servers.push(server("b", "Bravo", false)));
    let path = left(rt).path_key();
    let focus = path.clone();
    rt.update(move |_, tx| tx.focus(focus, false));
    frames(rt, 2);
    let end = if cfg!(target_os = "macos") {
        Key::Down
    } else {
        Key::End
    };
    press(rt, end, secondary());
    type_text(rt, "/no");
    right_click(rt, "b");
    press(rt, Key::Escape, Mods::NONE);
    assert_eq!(rt.focused_key(), Some(path));
    type_text(rt, "pe");
    assert!(left(rt).input.text.ends_with("/nope"));

    update(rt, true, |pane, tx| pane.dev_state("rename", tx));
    type_text(rt, "b");
    right_click(rt, "b");
    press(rt, Key::Escape, Mods::NONE);
    frames(rt, 30);
    type_text(rt, "c");
    assert_eq!(left(rt).rename.as_ref().unwrap().input.text, "bc.txt");
    assert!(dir.path().join("a.txt").exists());
    right_click(rt, "b");
    rt.click_by_role("menuitem", "Edit Server…");
    settle(rt, |app| files_of(app).local.rename.is_none());
    assert!(dir.path().join("bc.txt").exists());
}

#[test]
fn enter_commits_new_folder_name() {
    let dir = tempfile::tempdir().unwrap();
    let Some((mut fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    let root = dir.path().to_owned();
    update(rt, true, move |pane, _| pane.new_item(root, true));
    settle(rt, |app| files_of(app).local.rename.is_some());
    frames(rt, 2);
    type_text(rt, "nueva");
    press(rt, Key::Enter, Mods::NONE);
    let path = dir.path().join("nueva");
    settle(rt, move |_| path.is_dir());
    assert_eq!(names(dir.path()), ["nueva"]);
}

#[test]
fn new_text_file_never_overwrites_a_local_file() {
    let dir = tempfile::tempdir().unwrap();
    let original = dir.path().join("untitled.txt");
    fs::write(&original, b"keep this").unwrap();
    let path = crate::worker::block_on(Source::Local.create_file(dir.path().to_owned())).unwrap();
    assert_eq!(path, dir.path().join("untitled 2.txt"));
    assert_eq!(fs::read(path).unwrap(), b"");
    assert_eq!(fs::read(original).unwrap(), b"keep this");
}

#[test]
fn enter_commits_new_text_file_with_an_edited_extension() {
    let dir = tempfile::tempdir().unwrap();
    let Some((mut fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    update(rt, true, |pane, tx| pane.menu_action(Action::NewFile, tx));
    settle(rt, |app| files_of(app).local.rename.is_some());
    frames(rt, 2);
    let file = dir.path().join("untitled.txt");
    assert!(file.is_file());
    type_text(rt, "x");
    assert_eq!(left(rt).rename.as_ref().unwrap().input.text, "x.txt");
    press(rt, Key::Command('a'), secondary());
    type_text(rt, "x.py");
    press(rt, Key::Enter, Mods::NONE);
    let path = dir.path().join("x.py");
    settle(rt, move |_| path.exists());
    assert_eq!(fs::read(dir.path().join("x.py")).unwrap(), b"");
    assert!(!file.exists());
}

/// Focuses the path field and selects its text, with `entries` cached as
/// the root's listing.
fn edit_path(rt: &mut Runtime<App>, root: &Path, entries: &[(&str, bool)]) {
    let root = root.to_owned();
    let entries: Vec<(String, bool)> = entries
        .iter()
        .map(|(name, folder)| ((*name).to_owned(), *folder))
        .collect();
    update(rt, true, move |pane, tx| {
        tx.focus(pane.path_key(), false);
        assert!(pane.completion_names.is_empty());
        pane.completion_cache.insert(root, entries);
    });
    press(rt, Key::Command('a'), secondary());
}

#[test]
fn path_completion_keeps_editing_and_enter_navigates() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("Documents")).unwrap();
    fs::create_dir(dir.path().join("Downloads")).unwrap();
    let Some((mut fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    edit_path(
        rt,
        dir.path(),
        &[("Documents", true), ("Downloads", true), ("Dog.txt", false)],
    );
    type_text(rt, "do");
    assert_eq!(left(rt).completion_names, ["Documents", "Downloads"]);
    assert_eq!(left(rt).completion_highlight, None);
    press(rt, Key::Down, Mods::NONE);
    press(rt, Key::Tab, Mods::NONE);
    assert_eq!(left(rt).input.text, "Documents/");
    assert_eq!(left(rt).tree.root, dir.path());
    // A new edit in the same parent reuses its cached listing.
    update(rt, true, |pane, _| {
        pane.input.replace_text("do");
        pane.path_edited(true);
    });
    press(rt, Key::Down, Mods::NONE);
    press(rt, Key::Enter, Mods::NONE);
    let documents = dir.path().join("Documents");
    settle(rt, move |app| files_of(app).local.tree.root == documents);
    assert!(left(rt).completion_names.is_empty());
    assert!(left(rt).completion_cache.is_empty());
}

#[test]
fn path_escape_closes_suggestions_without_changing_the_text() {
    let dir = tempfile::tempdir().unwrap();
    let Some((mut fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    edit_path(rt, dir.path(), &[("Documents", true)]);
    type_text(rt, "doc");
    assert_eq!(left(rt).completion_names, ["Documents"]);
    press(rt, Key::Escape, Mods::NONE);
    assert!(left(rt).completion_names.is_empty());
    assert_eq!(left(rt).input.text, "doc");
}

#[test]
fn path_common_prefix_and_blur_preserve_navigation() {
    let dir = tempfile::tempdir().unwrap();
    let Some((mut fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    edit_path(
        rt,
        dir.path(),
        &[("Documents", true), ("documentary", true)],
    );
    type_text(rt, "do");
    press(rt, Key::Tab, Mods::NONE);
    {
        let pane = left(rt);
        assert_eq!(pane.input.text, "document");
        assert_eq!(pane.tree.root, dir.path());
        assert_eq!(pane.completion_highlight, None);
        assert_eq!(pane.completion_cache.len(), 1);
    }
    update(rt, true, |pane, tx| tx.focus(pane.list_key(), false));
    let pane = left(rt);
    assert!(pane.completion_cache.is_empty());
    assert!(pane.completion_names.is_empty());
    assert!(pane.completion_query.is_none());
    assert!(!pane.completion_pending);
}

#[test]
fn clicking_headers_sorts_cached_rows_and_toggles_only_that_pane() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("z-small"), "1").unwrap();
    fs::write(dir.path().join("a-large"), "1234").unwrap();
    let Some((mut fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    let size = format!("{}/header/Size", left(rt).key());
    let right_sort = right(rt).tree.sort;
    rt.click(&size);
    frames(rt, 2);
    {
        let pane = left(rt);
        assert_eq!(pane.tree.sort.column, SortColumn::Size);
        assert!(!pane.tree.sort.descending);
        assert_eq!(pane.tree.rows[0].entry().unwrap().name, "z-small");
        assert_eq!(right(rt).tree.sort, right_sort);
    }
    rt.click(&size);
    frames(rt, 2);
    let pane = left(rt);
    assert!(pane.tree.sort.descending);
    assert_eq!(pane.tree.rows[0].entry().unwrap().name, "a-large");
}

#[test]
fn columns_follow_the_allocated_width_after_a_quiet_resize() {
    let dir = tempfile::tempdir().unwrap();
    let Some((mut fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    let header = |rt: &Runtime<App>, label: &str| {
        rt.find(&format!("{}/header/{label}", left(rt).key()))
            .is_some()
    };
    rt.set_viewport((1800., 700.), 1.);
    frames(rt, 3);
    assert!(header(rt, "Permissions"));
    rt.set_viewport((850., 700.), 1.);
    frames(rt, 3);
    assert!(header(rt, "Size"));
    assert!(!header(rt, "Modified"));
    assert!(!header(rt, "Permissions"));
    rt.set_viewport((1800., 700.), 1.);
    frames(rt, 3);
    assert!(header(rt, "Permissions"));
}

#[test]
fn marquee_threshold_scroll_cancel_and_empty_click() {
    let dir = files_in(60);
    let Some((mut fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    let root = dir.path().to_owned();
    update(rt, true, move |pane, tx| {
        pane.tree.select(0, Selection::Single);
        let start = (200., 4.);
        // A couple of points is still a click on the row.
        pane.begin_marquee(start, Selection::Single, 1, tx);
        pane.move_marquee((202., 5.), tx);
        assert!(!pane.marquee.as_ref().unwrap().active);
        pane.end_marquee(tx);
        assert_eq!(pane.tree.selected.len(), 1);
        // Scrolled 250 points (ten rows), a box from row 10 to row 12.
        pane.scroll_y = 250.;
        pane.begin_marquee(start, Selection::Single, 1, tx);
        pane.move_marquee((220., 54.), tx);
        assert!(pane.marquee.as_ref().unwrap().active);
        assert_eq!(pane.tree.selected.len(), 3);
        assert!(pane.tree.selected.contains(root.join("010.txt").as_path()));
        // Escape restores the selection the box started from.
        assert!(pane.cancel_marquee());
        assert_eq!(pane.tree.selected.len(), 1);
        assert!(pane.tree.selected.contains(root.join("000.txt").as_path()));
        // A click below the rows clears the selection.
        pane.scroll_y = 0.;
        pane.begin_marquee((200., 2000.), Selection::Single, 1, tx);
        pane.end_marquee(tx);
        assert!(pane.tree.selected.is_empty());
    });
}

fn row_point(rt: &Runtime<App>, name: &str, x: f32) -> (f32, f32) {
    let pane = left(rt);
    let path = pane.tree.root.join(name);
    // Virtual rows take their key from the list; the name is the row's own.
    let (_, y) = rt.find(&format!("{}/name", pane.row_key(&path))).unwrap();
    let (list_x, _) = rt.find(&pane.list_key()).unwrap();
    let list_left = list_x - pane.width / 2.;
    (list_left + x, y)
}

fn drag(rt: &mut Runtime<App>, (x, y): (f32, f32), (dx, dy): (f32, f32)) {
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    frames(rt, 1);
    for step in 1..=5 {
        let f = step as f32 / 5.;
        rt.pointer_move(x + dx * f, y + dy * f);
        frames(rt, 1);
    }
}

fn selected(rt: &Runtime<App>) -> Vec<String> {
    let pane = left(rt);
    let mut names: Vec<String> = pane
        .tree
        .selected
        .iter()
        .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn row_clicks_and_marquee_release() {
    let dir = files_in(8);
    let Some((mut fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    // x = 190 is past the name, before the metadata columns.
    let first = row_point(rt, "000.txt", 190.);
    click_at(rt, first);
    assert_eq!(selected(rt), ["000.txt"]);
    // Modifier clicks reach the same path with Toggle and Extend.
    select(rt, true, &["000.txt", "001.txt"]);
    assert_eq!(selected(rt).len(), 2);
    // A box from an unselected row down two rows selects three, and its
    // release is not a click. (A selected row drags its files instead.)
    click_at(rt, row_point(rt, "005.txt", 190.));
    assert_eq!(selected(rt), ["005.txt"]);
    drag(rt, first, (10., 50.));
    rt.pointer_up(first.0 + 10., first.1 + 50.);
    frames(rt, 2);
    assert_eq!(selected(rt), ["000.txt", "001.txt", "002.txt"]);
    assert!(left(rt).marquee.is_none());
    click_at(rt, row_point(rt, "005.txt", 190.));
    click_at(rt, first);
    assert_eq!(selected(rt), ["000.txt"]);
    // A click below the rows clears the selection.
    click_at(rt, (first.0, first.1 + 300.));
    assert!(selected(rt).is_empty());
}

#[test]
fn a_click_on_a_name_selects_the_row_and_a_second_one_opens_the_folder() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("Documents");
    fs::create_dir(&folder).unwrap();
    let Some((mut fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    update(rt, true, |pane, _| pane.tree.select(0, Selection::Toggle));
    let name = format!("{}/name", left(rt).row_key(&folder));
    rt.click(&name);
    frames(rt, 2);
    assert_eq!(selected(rt), ["Documents"]);
    assert!(left(rt).marquee.is_none());
    rt.click(&name);
    settle(rt, move |app| files_of(app).local.tree.root == folder);
    assert!(left(rt).marquee.is_none());
}

#[test]
fn clicking_a_disclosure_arrow_does_not_arm_a_marquee() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("Documents");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("inner.txt"), "").unwrap();
    fs::write(dir.path().join("note.txt"), "").unwrap();
    let Some((mut fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    let before = selected(rt);
    let arrow = format!("{}/disclose", left(rt).row_key(&folder));
    rt.click(&arrow);
    let expanded = folder.clone();
    settle(rt, move |app| {
        files_of(app)
            .local
            .tree
            .expanded
            .contains(expanded.as_path())
    });
    assert!(left(rt).marquee.is_none());
    // Moving afterwards with no button held must not draw a box.
    let (x, y) = rt.find(&arrow).unwrap();
    rt.pointer_move(x + 30., y + 60.);
    frames(rt, 2);
    assert!(left(rt).marquee.is_none());
    assert_eq!(selected(rt), before);
}

fn arrow_point(rt: &Runtime<App>, pane: &Pane, folder: &Path) -> (f32, f32) {
    rt.find(&format!("{}/disclose", pane.row_key(folder)))
        .unwrap()
}

/// A press and release without a frame after it.
fn quick_press(rt: &mut Runtime<App>, (x, y): (f32, f32)) {
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
}

fn is_open(pane: &Pane, folder: &Path) -> bool {
    pane.tree.rows[pane.row_index(folder).unwrap()].expanded
}

/// Rune counts quick presses in one place as 2, 3, 4…, and time only passes
/// with the frames here, so all of these are one run.
#[test]
fn every_quick_press_on_a_disclosure_arrow_toggles_the_folder() {
    let (local, remote) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    for dir in [&local, &remote] {
        fs::create_dir(dir.path().join("Documents")).unwrap();
        fs::write(dir.path().join("Documents/inner.txt"), "").unwrap();
        fs::write(dir.path().join("note.txt"), "").unwrap();
    }
    for left_pane in [true, false] {
        let pane = if left_pane { left } else { right };
        let root = if left_pane { &local } else { &remote }.path();
        let folder = root.join("Documents");
        // On a selected row, all of which takes presses, and on another.
        for row in ["Documents", "note.txt"] {
            // A new pane each time, so the first presses find it loading.
            let Some(mut fixture) = open(local.path(), remote.path()) else {
                return;
            };
            let rt = &mut fixture.rt;
            select(rt, left_pane, &[row]);
            let selection = pane(rt).tree.selected.clone();
            let at = arrow_point(rt, pane(rt), &folder);
            rt.pointer_move(at.0, at.1);
            for press in 1..=9 {
                quick_press(rt, at);
                frames(rt, 1);
                assert_eq!(is_open(pane(rt), &folder), press % 2 == 1, "press {press}");
            }
            // Presses that share a frame count one by one too.
            for presses in [2, 3, 2, 3] {
                let before = is_open(pane(rt), &folder);
                for _ in 0..presses {
                    quick_press(rt, at);
                }
                frames(rt, 1);
                let toggled = is_open(pane(rt), &folder) != before;
                assert_eq!(toggled, presses % 2 == 1, "{presses} in a frame");
            }
            assert!(is_open(pane(rt), &folder));
            settle(rt, move |app| {
                let files = files_of(app);
                let pane = if left_pane {
                    files.left()
                } else {
                    files.remote.as_ref().unwrap()
                };
                let rows = &pane.tree.rows;
                rows.len() == 3 && rows.iter().all(|row| row.entry().is_some())
            });
            let pane = pane(rt);
            assert_eq!(pane.tree.root, root);
            assert!(pane.location.is_none(), "nothing is being opened");
            assert_eq!(pane.tree.selected, selection);
            assert!(pane.marquee.is_none());
        }
    }
}

#[test]
fn a_press_on_the_arrow_of_a_folder_that_is_gone_does_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("Documents");
    fs::create_dir(&folder).unwrap();
    let Some((mut fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    update(rt, true, move |pane, _| {
        pane.tree
            .finish(pane.tree.root.as_path().into(), Ok(Vec::new()));
        pane.toggle_expanded(folder.as_path().into());
        assert!(pane.tree.expanded.is_empty());
        assert!(pane.expansion.is_none());
    });
}

/// The next press would hit another row if the list went to the cursor.
#[test]
fn a_disclosure_arrow_stays_under_the_pointer_and_the_keys_still_scroll() {
    let dir = files_in(60);
    let folder = dir.path().join("Documents");
    fs::create_dir(&folder).unwrap();
    for index in 0..60 {
        fs::write(folder.join(format!("in-{index:02}.txt")), "").unwrap();
    }
    let Some((mut fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    // Opening the folder, which is first, pushes the cursor's row out below.
    select(rt, true, &["005.txt"]);
    let at = arrow_point(rt, left(rt), &folder);
    rt.pointer_move(at.0, at.1);
    let listed = folder.clone();
    quick_press(rt, at);
    settle(rt, move |app| {
        let tree = &files_of(app).local.tree;
        tree.has_branch(&listed) && tree.rows.len() == 121
    });
    for press in 2..=7 {
        quick_press(rt, at);
        frames(rt, 2);
        assert_eq!(is_open(left(rt), &folder), press % 2 == 1, "press {press}");
        assert_eq!(left(rt).scroll_y, 0., "press {press}");
        assert_eq!(arrow_point(rt, left(rt), &folder), at, "press {press}");
    }
    // Left and Right show the row they act on.
    select(rt, true, &["Documents"]);
    for (key, open) in [(Key::Left, false), (Key::Right, true)] {
        let scroll = left(rt).scroll_key();
        rt.update(move |_, tx| tx.scroll_to_instant(scroll, 0., 300.));
        frames(rt, 2);
        assert_eq!(left(rt).scroll_y, 300.);
        press(rt, key, Mods::NONE);
        assert_eq!(is_open(left(rt), &folder), open);
        assert_eq!(left(rt).scroll_y, 0.);
    }
}

#[test]
fn pressing_blank_space_of_a_selected_row_does_not_start_a_box() {
    let dir = files_in(6);
    let Some((mut fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    select(rt, true, &["000.txt", "001.txt"]);
    let first = row_point(rt, "000.txt", 190.);
    // Dragging from a selected row's blank space drags the files.
    drag(rt, first, (10., 75.));
    assert!(left(rt).marquee.is_none());
    assert_eq!(selected(rt), ["000.txt", "001.txt"]);
    rt.pointer_up(first.0 + 10., first.1 + 75.);
    frames(rt, 2);
    assert!(left(rt).marquee.is_none());
    // The same blank space on an unselected row still starts a box.
    let fourth = row_point(rt, "003.txt", 190.);
    drag(rt, fourth, (10., 25.));
    assert!(left(rt).marquee.as_ref().is_some_and(|m| m.active));
    assert_eq!(selected(rt), ["003.txt", "004.txt"]);
    rt.pointer_up(fourth.0 + 10., fourth.1 + 25.);
    frames(rt, 2);
}

#[test]
fn refresh_toolbar_shows_its_shortcut() {
    let dir = tempfile::tempdir().unwrap();
    let Some((fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let key = format!("{}/refresh", left(&fixture.rt).key());
    let help = fixture
        .rt
        .elements()
        .iter()
        .find(|element| element.key.as_deref() == Some(key.as_str()))
        .and_then(|element| element.help.clone());
    assert_eq!(
        help.as_deref(),
        Some(crate::keys::shortcut("Refresh · ⌘R", "Refresh · Ctrl+R"))
    );
}

// Cut and paste.

#[test]
fn cut_dims_the_selection_and_keeps_it_from_other_apps() {
    let _clipboard = clipboard();
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "a").unwrap();
    fs::write(dir.path().join("b.txt"), "b").unwrap();
    let Some((mut fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    select(rt, true, &["a.txt"]);
    press(rt, Key::Command('x'), secondary());
    let a = dir.path().join("a.txt");
    assert_eq!(cut_paths(rt), Some(vec![a.clone()]));
    let rows = left(rt).cut_rows().unwrap();
    assert!(rows.contains(&a) && !rows.contains(&dir.path().join("b.txt")));
    // The clipboard carries the path as text and the cut token, no files.
    let copy = rt.take_copy_request();
    assert!(copy.is_some(), "the cut reached the clipboard");
}

#[test]
fn escape_in_the_list_clears_the_cut() {
    let _clipboard = clipboard();
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "a").unwrap();
    let Some((mut fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    select(rt, true, &["a.txt"]);
    press(rt, Key::Command('x'), secondary());
    assert!(cut_paths(rt).is_some());
    press(rt, Key::Escape, Mods::NONE);
    assert_eq!(cut_paths(rt), None);
    assert!(left(rt).cut_rows().is_none());
}

#[test]
fn cut_in_the_rename_field_cuts_text() {
    let _clipboard = clipboard();
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "a").unwrap();
    let Some((mut fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    update(rt, true, |pane, tx| pane.dev_state("rename", tx));
    press(rt, Key::Command('x'), secondary());
    assert_eq!(cut_paths(rt), None);
    assert_eq!(left(rt).rename.as_ref().unwrap().input.text, ".txt");
}

#[test]
fn a_listing_without_the_cut_items_clears_the_cut() {
    let _clipboard = clipboard();
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "a").unwrap();
    fs::write(dir.path().join("b.txt"), "b").unwrap();
    let Some((mut fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    update(rt, true, |pane, tx| {
        pane.tree.select_all();
        pane.finder_cut(tx);
    });
    fs::remove_file(dir.path().join("a.txt")).unwrap();
    update(rt, true, |pane, _| pane.refresh());
    let b = dir.path().join("b.txt");
    settle(rt, move |app| {
        app.ws.finder.borrow().cut_paths() == Some(vec![b.clone()])
    });
    fs::remove_file(dir.path().join("b.txt")).unwrap();
    update(rt, true, |pane, _| pane.refresh());
    settle(rt, |app| app.ws.finder.borrow().cut_paths().is_none());
}

#[test]
fn paste_moves_local_files_and_rejects_a_folder_into_itself() {
    let _clipboard = clipboard();
    let (_dir, local, remote) = sides();
    fs::create_dir_all(local.join("dir")).unwrap();
    fs::write(local.join("a.txt"), "a").unwrap();
    fs::write(local.join("b.txt"), "b").unwrap();
    fs::write(remote.join("r.txt"), "r").unwrap();
    let Some(mut fixture) = open(&local, &remote) else {
        return;
    };
    let rt = &mut fixture.rt;
    select(rt, true, &["a.txt"]);
    press(rt, Key::Command('x'), secondary());
    select(rt, true, &["dir"]);
    press(rt, Key::Command('v'), secondary());
    let moved = local.join("dir/a.txt");
    settle(rt, move |_| moved.exists());
    assert!(!local.join("a.txt").exists());
    assert_eq!(cut_paths(rt), None);

    // The same folder: nothing to move, and the cut is spent.
    select(rt, true, &["b.txt"]);
    press(rt, Key::Command('x'), secondary());
    press(rt, Key::Command('v'), secondary());
    assert!(local.join("b.txt").exists());
    assert_eq!(cut_paths(rt), None);

    // A folder into itself is refused and stays cut.
    select(rt, true, &["dir"]);
    press(rt, Key::Command('x'), secondary());
    press(rt, Key::Command('v'), secondary());
    assert!(local.join("dir/a.txt").exists());
    assert_eq!(cut_paths(rt), Some(vec![local.join("dir")]));
    assert_eq!(
        notice(rt).as_deref(),
        Some("A folder can't be moved into itself")
    );
}

#[test]
fn paste_on_another_filesystem_keeps_the_originals() {
    let _clipboard = clipboard();
    let (_dir, local, remote) = sides();
    fs::write(local.join("a.txt"), "a").unwrap();
    fs::write(remote.join("r.txt"), "r").unwrap();
    let Some(mut fixture) = open(&local, &remote) else {
        return;
    };
    let rt = &mut fixture.rt;
    select(rt, true, &["a.txt"]);
    press(rt, Key::Command('x'), secondary());
    update(rt, false, |pane, tx| pane.finder_paste(tx));
    assert!(local.join("a.txt").exists() && !remote.join("a.txt").exists());
    assert_eq!(cut_paths(rt), Some(vec![local.join("a.txt")]));
    assert_eq!(
        notice(rt).as_deref(),
        Some("Cut files can only be moved within this computer. Use Copy to copy them here.")
    );
}

/// Shares the selection from the file menu, opened on the first row.
fn share(rt: &mut Runtime<App>, left: bool) {
    update(rt, left, |pane, tx| {
        pane.open_menu(Some(0), 200., 130., tx);
        pane.menu_action(Action::Share, tx);
    });
}

/// The share menus this test opened since the last call.
fn shared() -> Vec<Opened> {
    OPENED.take()
}

#[test]
fn sharing_local_files_opens_the_menu_on_them_at_once() {
    let _clipboard = clipboard();
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("fotos ñ")).unwrap();
    fs::write(dir.path().join("a #1.txt"), "a").unwrap();
    fs::write(dir.path().join("b.txt"), "b").unwrap();
    let Some((mut fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    let change = finder::change_count();
    select(rt, true, &["fotos ñ", "a #1.txt"]);
    share(rt, true);
    assert!(left(rt).menu.is_none());
    let items = vec![
        (dir.path().join("fotos ñ"), true),
        (dir.path().join("a #1.txt"), false),
    ];
    let opened = shared().remove(0);
    assert_eq!((opened.items, opened.at), (items, (200., 130.)));
    assert_eq!(finder::change_count(), change);

    // macOS couldn't show it.
    share(rt, true);
    (shared().remove(0).failed)();
    settle(rt, |app| files_of(app).transfers.error.is_some());
    assert_eq!(
        files_of(&rt.state).transfers.error.as_deref(),
        Some("Couldn't open the share menu")
    );
}

#[test]
fn sharing_remote_files_prepares_copies_without_replacing_a_copy() {
    let _clipboard = clipboard();
    let (_dir, local, remote) = sides();
    fs::create_dir(remote.join("docs")).unwrap();
    fs::write(remote.join("docs/n ñ.txt"), "n").unwrap();
    fs::write(remote.join("report.txt"), "report").unwrap();
    let Some(mut fixture) = open(&local, &remote) else {
        return;
    };
    let rt = &mut fixture.rt;
    select(rt, false, &["docs", "report.txt"]);
    let change = finder::change_count();
    update(rt, false, |pane, tx| pane.finder_copy(true, tx));
    share(rt, false);
    let opened = || OPENED.with_borrow(|opened| opened.len());
    // Both arrive, and only the copy writes to the clipboard.
    settle(rt, move |_| {
        opened() == 1 && finder::change_count() > change
    });
    assert_eq!(finder::change_count(), change + 1);
    let Opened { items, at, .. } = shared().remove(0);
    assert_eq!(at, (200., 130.));
    let find = |name: &str| items.iter().find(|(path, _)| path.ends_with(name)).unwrap();
    let ((docs, true), (report, false)) = (find("docs"), find("report.txt")) else {
        panic!("{items:?}");
    };
    assert_eq!(items.len(), 2);
    assert_eq!(fs::read_to_string(docs.join("n ñ.txt")).unwrap(), "n");
    assert_eq!(fs::read_to_string(report).unwrap(), "report");
    assert!(!finder::valid_external_paths(std::slice::from_ref(report)));
    assert!(
        rt.state
            .ws
            .queue
            .rows
            .iter()
            .any(|row| row.name() == "Prepared to share")
    );

    // The copies outlive the connection, not Vela.
    rt.update(|s: &mut App, _| {
        s.ws.connections.remove("a");
    });
    frames(rt, 2);
    assert!(report.exists());
    rt.update(|s: &mut App, _| s.ws.begin_quit());
    assert!(!report.exists() && !docs.exists());
}

#[test]
fn sharing_remote_files_over_the_limit_says_so() {
    let (_dir, local, remote) = sides();
    let big = fs::File::create(remote.join("big.iso")).unwrap();
    big.set_len(crate::files::staging::BYTE_LIMIT + 1).unwrap();
    let Some(mut fixture) = open(&local, &remote) else {
        return;
    };
    let rt = &mut fixture.rt;
    select(rt, false, &["big.iso"]);
    share(rt, false);
    settle(rt, |app| files_of(app).transfers.error.is_some());
    let error = files_of(&rt.state).transfers.error.clone().unwrap();
    assert!(
        error.starts_with("Files over 2 GB can't be shared from a server."),
        "{error}"
    );
    assert!(shared().is_empty());
}

/// The left pane shows the same server as the right one.
fn same_server_left(rt: &mut Runtime<App>, path: PathBuf) {
    rt.update(move |s: &mut App, tx| {
        let session = match s.ws.connections.get("a") {
            Some(Connection::Connected { session, .. }) => session.clone(),
            _ => unreachable!(),
        };
        let files = s.ws.files_mut("a").unwrap();
        files.set_left(Some(("a".into(), "a".into(), session, path)), false);
        s.ws.dispatch_files(tx);
    });
    settle(rt, |app| {
        let left = files_of(app).left();
        left.location.is_none() && left.tree.rows.iter().all(|row| row.entry().is_some())
    });
    assert!(left(rt).width > 0., "it knows its place");
}

#[test]
fn remote_cut_moves_into_another_pane_of_the_same_server() {
    let _clipboard = clipboard();
    let fixture_dir = tempfile::tempdir().unwrap();
    let (one, two) = (
        fixture_dir.path().join("one"),
        fixture_dir.path().join("two"),
    );
    fs::create_dir_all(one.join("sub")).unwrap();
    fs::create_dir_all(&two).unwrap();
    fs::write(one.join("f.txt"), "f").unwrap();
    fs::write(one.join("sub/g.txt"), "g").unwrap();
    fs::write(two.join("t.txt"), "t").unwrap();
    let Some(mut fixture) = open(fixture_dir.path(), &two) else {
        return;
    };
    let rt = &mut fixture.rt;
    same_server_left(rt, one.clone());
    update(rt, true, |pane, tx| {
        pane.tree.select_all();
        pane.finder_cut(tx);
    });
    update(rt, false, |pane, tx| pane.finder_paste(tx));
    let (f, g) = (two.join("f.txt"), two.join("sub/g.txt"));
    settle(rt, move |_| f.exists() && g.exists());
    assert!(!one.join("f.txt").exists() && !one.join("sub").exists());
    assert_eq!(cut_paths(rt), None);
    // The source pane lists the move through the shared session.
    settle(rt, |app| files_of(app).left().tree.count == 0);
}

#[test]
fn a_later_copy_wins_over_the_cut() {
    let _clipboard = clipboard();
    let fixture_dir = tempfile::tempdir().unwrap();
    let (one, two) = (
        fixture_dir.path().join("one"),
        fixture_dir.path().join("two"),
    );
    fs::create_dir_all(&one).unwrap();
    fs::create_dir_all(&two).unwrap();
    fs::write(one.join("f.txt"), "f").unwrap();
    fs::write(two.join("t.txt"), "t").unwrap();
    let Some(mut fixture) = open(fixture_dir.path(), &two) else {
        return;
    };
    let rt = &mut fixture.rt;
    same_server_left(rt, one.clone());

    // Text copied in another app replaces the cut on the clipboard.
    select(rt, true, &["f.txt"]);
    press(rt, Key::Command('x'), secondary());
    finder::copied_elsewhere();
    update(rt, false, |pane, tx| pane.finder_paste(tx));
    assert_eq!(cut_paths(rt), None);
    assert!(one.join("f.txt").exists() && !two.join("f.txt").exists());

    // Copy for the other pane (F4) after Cut copies instead of moving.
    select(rt, true, &["f.txt"]);
    press(rt, Key::Command('x'), secondary());
    assert!(cut_paths(rt).is_some());
    press(rt, Key::Function(4), Mods::NONE);
    assert_eq!(cut_paths(rt), None);
    update(rt, false, |pane, tx| pane.finder_paste(tx));
    let copied = two.join("f.txt");
    settle(rt, move |_| copied.exists());
    assert_eq!(fs::read(one.join("f.txt")).unwrap(), b"f");
}

#[test]
fn disconnecting_forgets_a_remote_cut() {
    let _clipboard = clipboard();
    let (_dir, local, remote) = sides();
    fs::write(local.join("a.txt"), "a").unwrap();
    fs::write(remote.join("r.txt"), "r").unwrap();
    let Some(mut fixture) = open(&local, &remote) else {
        return;
    };
    let session = fixture._sftp.session.clone();
    let rt = &mut fixture.rt;
    // A local cut survives another session's disconnect.
    select(rt, true, &["a.txt"]);
    press(rt, Key::Command('x'), secondary());
    rt.state.ws.finder.borrow_mut().forget_session(&session);
    assert!(cut_paths(rt).is_some());

    update(rt, false, |pane, tx| {
        pane.tree.select_all();
        pane.finder_cut(tx);
    });
    assert_eq!(cut_paths(rt), Some(vec![remote.join("r.txt")]));
    rt.state.ws.finder.borrow_mut().forget_session(&session);
    assert_eq!(cut_paths(rt), None);
}

// Permissions.

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
}

fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn dialog(rt: &Runtime<App>) -> Option<&PermissionsDialog> {
    files_of(&rt.state).transfers.permissions.as_ref()
}

/// Opens Permissions for the right pane's selection.
fn open_permissions(rt: &mut Runtime<App>) {
    update(rt, false, |pane, tx| {
        pane.menu_action(Action::Permissions, tx)
    });
    assert!(dialog(rt).is_some(), "the dialog opened");
}

fn change(rt: &mut Runtime<App>, f: impl FnOnce(&mut PermissionsDialog) + 'static) {
    rt.update(move |s: &mut App, _| {
        let files = s.ws.files_mut("a").unwrap();
        f(files.transfers.permissions.as_mut().unwrap());
    });
}

fn apply(rt: &mut Runtime<App>) {
    rt.update(|s: &mut App, tx| s.ws.apply_permissions("a", tx));
    settle(rt, |app| files_of(app).transfers.permissions.is_none());
}

#[test]
fn the_menu_item_is_remote_only_and_skips_symlink_selections() {
    let (_dir, local, remote) = sides();
    fs::write(local.join("l.txt"), "l").unwrap();
    fs::write(remote.join("r.txt"), "r").unwrap();
    symlink(remote.join("r.txt"), remote.join("s-link")).unwrap();
    let Some(mut fixture) = open(&local, &remote) else {
        return;
    };
    let rt = &mut fixture.rt;
    select(rt, true, &["l.txt"]);
    assert!(left(rt).permissions_item() == PermissionsItem::Hidden);
    select(rt, false, &["r.txt"]);
    assert!(right(rt).permissions_item() == PermissionsItem::Enabled);
    select(rt, false, &["s-link"]);
    assert!(right(rt).permissions_item() == PermissionsItem::Disabled);
    update(rt, false, |pane, tx| {
        pane.menu_action(Action::Permissions, tx)
    });
    assert!(dialog(rt).is_none());
    select(rt, false, &["r.txt", "s-link"]);
    assert!(right(rt).permissions_item() == PermissionsItem::Enabled);
}

#[test]
fn applies_changed_bits_per_item_and_recursively() {
    let (fixture_dir, local, remote) = sides();
    let outside = fixture_dir.path().join("outside.txt");
    fs::create_dir_all(&local).unwrap();
    fs::write(local.join("l.txt"), "l").unwrap();
    fs::create_dir_all(remote.join("dir/inner")).unwrap();
    for (name, value) in [("a.txt", 0o644), ("b.sh", 0o755)] {
        fs::write(remote.join(name), name).unwrap();
        set_mode(&remote.join(name), value);
    }
    fs::write(remote.join("dir/inner/c.txt"), "c").unwrap();
    fs::write(&outside, "outside").unwrap();
    set_mode(&outside, 0o646);
    symlink(&outside, remote.join("link")).unwrap();
    for (path, value) in [
        (remote.join("dir"), 0o757),
        (remote.join("dir/inner"), 0o757),
        (remote.join("dir/inner/c.txt"), 0o646),
    ] {
        set_mode(&path, value);
    }
    let Some(mut fixture) = open(&local, &remote) else {
        return;
    };
    let rt = &mut fixture.rt;

    // Mixed execute bits stay per item; only group write changes.
    select(rt, false, &["a.txt", "b.sh", "link"]);
    open_permissions(rt);
    {
        let dialog = dialog(rt).unwrap();
        assert!(dialog.draft.has_mixed());
        assert_eq!(dialog.draft.symbolic(), "rw?r-?r-?");
    }
    change(rt, |dialog| dialog.toggle(0o020));
    apply(rt);
    assert_eq!(mode(&remote.join("a.txt")), 0o664);
    assert_eq!(mode(&remote.join("b.sh")), 0o775);
    assert_eq!(mode(&outside), 0o646, "the link target is unchanged");
    assert_eq!(notice(rt).as_deref(), Some("Skipped 1 symbolic link"));
    // The listing refreshes, so the Permissions column shows the new mode.
    settle(rt, |app| {
        files_of(app)
            .remote
            .as_ref()
            .unwrap()
            .tree
            .rows
            .iter()
            .any(|row| {
                row.entry().is_some_and(|entry| {
                    entry.name == "a.txt" && entry.mode.map(|mode| mode & 0o7777) == Some(0o664)
                })
            })
    });

    // Clearing others write recursively keeps execute on folders.
    select(rt, false, &["dir"]);
    open_permissions(rt);
    change(rt, |dialog| {
        dialog.set_scope(Scope::Everything);
        dialog.toggle(0o002);
    });
    apply(rt);
    assert_eq!(mode(&remote.join("dir")), 0o755);
    assert_eq!(mode(&remote.join("dir/inner")), 0o755);
    assert_eq!(mode(&remote.join("dir/inner/c.txt")), 0o644);
}

#[test]
fn the_octal_field_validates_and_makes_every_bit_explicit() {
    let (_dir, local, remote) = sides();
    fs::write(local.join("l.txt"), "l").unwrap();
    for (name, value) in [("a.txt", 0o644), ("b.sh", 0o4755)] {
        fs::write(remote.join(name), name).unwrap();
        set_mode(&remote.join(name), value);
    }
    let Some(mut fixture) = open(&local, &remote) else {
        return;
    };
    let rt = &mut fixture.rt;
    select(rt, false, &["a.txt"]);
    open_permissions(rt);
    {
        let dialog = dialog(rt).unwrap();
        assert_eq!(dialog.octal.text, "644");
        assert!(!dialog.can_apply(), "nothing changed yet");
    }
    let type_octal = |rt: &mut Runtime<App>, text: &'static str| {
        change(rt, move |dialog| {
            dialog.octal.replace_text(text);
            dialog.octal_edited();
        });
    };
    type_octal(rt, "75a");
    assert!(!dialog(rt).unwrap().can_apply());
    type_octal(rt, "0640");
    {
        let dialog = dialog(rt).unwrap();
        assert!(dialog.can_apply());
        assert_eq!(dialog.draft.mode(), Some(0o640));
        assert_eq!(dialog.draft.symbolic(), "rw-r-----");
    }
    apply(rt);
    assert_eq!(mode(&remote.join("a.txt")), 0o640);

    // A mixed selection shows an empty field and opens Advanced for setuid.
    select(rt, false, &["a.txt", "b.sh"]);
    open_permissions(rt);
    {
        let dialog = dialog(rt).unwrap();
        assert_eq!(dialog.octal.text, "");
        assert!(dialog.advanced);
        assert!(!dialog.can_apply());
    }
    rt.update(|s: &mut App, tx| s.ws.cancel_permissions("a", tx));
    frames(rt, 2);
    assert!(dialog(rt).is_none());
    assert_eq!(mode(&remote.join("b.sh")), 0o4755);
}

// Large listings.

#[test]
#[ignore = "10k pane rows performance benchmark"]
fn benchmark_perf_suite() {
    use std::hint::black_box;
    let directory = tempfile::tempdir_in("/tmp").unwrap();
    let root = directory.path();
    for index in (0..10_000).rev() {
        fs::File::create(root.join(format!("File{index}"))).unwrap();
    }
    let report = |metric: &str, start: Instant| {
        eprintln!(
            "perf {metric} {:.6} ms",
            start.elapsed().as_secs_f64() * 1000.
        );
    };
    let Some((mut fixture, _remote)) = open_local(root) else {
        return;
    };
    let rt = &mut fixture.rt;
    assert_eq!(left(rt).tree.count, 10_000);
    let root = root.to_owned();
    update(rt, true, move |pane, _| {
        let dragged = [root.join("File0")];
        let now = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_767_268_800);
        for _ in 0..5 {
            pane.tree.select(8_000, Selection::Single);
            let start = Instant::now();
            for _ in 0..1_000 {
                black_box(pane.tree.cursor_index());
                pane.tree.step(true, Selection::Single);
            }
            report("tree_cursor_step_10000_x1000", start);
            assert_eq!(pane.tree.cursor_index(), Some(9_000));

            let start = Instant::now();
            for index in 5_000..5_500 {
                black_box(drop_target::resolve(
                    &pane.tree.rows,
                    &root,
                    Some(index),
                    dragged.iter().map(PathBuf::as_path),
                    false,
                ));
            }
            report("drop_resolve_10000_x500", start);

            let start = Instant::now();
            let today = now.into();
            for row in &pane.tree.rows {
                if let RowState::Entry(child) = &row.state {
                    black_box(child.mtime_parts.as_ref().map(|time| time.text(today)));
                }
            }
            report("modified_10000", start);
        }
    });
    // Scrolling the 10k rows frame by frame.
    let list = left(rt).list_key();
    let (x, y) = rt.find(&list).unwrap();
    let start = Instant::now();
    for _ in 0..200 {
        rt.wheel(x, y, -120.);
        rt.frame(1. / 60.);
    }
    report("scroll_frames_10000_x200", start);
}

/// A remote pane with `sub/` and `report.txt`, an empty local pane, and the
/// staged copy a finished drag of `report.txt` left behind.
#[cfg(target_os = "linux")]
struct StagedDrag {
    fixture: Fixture,
    local: tempfile::TempDir,
    remote: tempfile::TempDir,
    staging: tempfile::TempDir,
}

#[cfg(target_os = "linux")]
impl StagedDrag {
    fn open() -> Option<Self> {
        let (local, remote) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        fs::create_dir(remote.path().join("sub")).unwrap();
        fs::write(remote.path().join("report.txt"), "report").unwrap();
        let mut fixture = open(local.path(), remote.path())?;
        fixture.rt.set_os_drag(true);
        Some(Self {
            fixture,
            local,
            remote,
            staging: tempfile::tempdir().unwrap(),
        })
    }

    fn stage(&mut self) -> PathBuf {
        let directory = crate::files::staging::create(self.staging.path()).unwrap();
        let copy = directory.path().join("report.txt");
        fs::write(&copy, "report").unwrap();
        let (source, staged) = (self.remote.path().join("report.txt"), copy.clone());
        update(&mut self.fixture.rt, false, move |pane, _| {
            pane.stage_for_test(&source, &staged, directory);
        });
        copy
    }

    fn row(&self, name: &str) -> (f32, f32) {
        let pane = right(&self.fixture.rt);
        let key = pane.row_key(&self.remote.path().join(name));
        self.fixture.rt.find(&format!("{key}/name")).unwrap()
    }

    /// Presses the report and pulls it past the drag threshold.
    fn pull(&mut self) {
        self.pull_by(10., 10.);
    }

    fn pull_by(&mut self, dx: f32, dy: f32) {
        let (x, y) = self.row("report.txt");
        let rt = &mut self.fixture.rt;
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        frames(rt, 1);
        rt.pointer_move(x + dx, y + dy);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn staged_remote_files_start_as_a_copy_only_file_drag() {
    let Some(mut t) = StagedDrag::open() else {
        return;
    };
    // Not staged yet: the drag stays inside the window.
    t.pull();
    assert!(t.fixture.rt.take_drag_out().is_none());
    frames(&mut t.fixture.rt, 1);
    assert!(right(&t.fixture.rt).dragging);
    assert!(files_of(&t.fixture.rt.state).payload_drag.is_some());
    t.fixture.rt.cancel_pointer();
    frames(&mut t.fixture.rt, 2);
    assert!(!right(&t.fixture.rt).dragging);
    assert!(files_of(&t.fixture.rt.state).payload_drag.is_none());

    let copy = t.stage();
    t.pull();
    let start = t.fixture.rt.take_drag_out().expect("a native drag");
    assert_eq!(start.item.paths(), std::slice::from_ref(&copy));
    assert!(start.item.offers(rune::DragOperation::Copy));
    assert!(!start.item.offers(rune::DragOperation::Move));
    assert!(!start.item.offers(rune::DragOperation::Link));
    assert!(start.item.drops_within_app());
    frames(&mut t.fixture.rt, 1);
    assert!(files_of(&t.fixture.rt.state).dragging_natively());

    // Dropped in another app.
    t.fixture
        .rt
        .finish_drag_out(start.path, rune::DragOutcome::Copied);
    frames(&mut t.fixture.rt, 2);
    assert!(!files_of(&t.fixture.rt.state).dragging_natively());
    assert!(!right(&t.fixture.rt).dragging && !right(&t.fixture.rt).native_drag);
    assert_eq!(names(t.remote.path()), ["report.txt", "sub"]);
    assert_eq!(fs::read_to_string(copy).unwrap(), "report");
}

/// The list scrolls, but a drag along it is a drag as much as one across it.
#[cfg(target_os = "linux")]
#[test]
fn a_staged_file_can_be_dragged_out_in_every_direction() {
    let Some(mut t) = StagedDrag::open() else {
        return;
    };
    t.stage();
    for (dx, dy) in [(10., 0.), (-10., 0.), (0., 10.), (0., -10.), (9., 3.)] {
        t.pull_by(dx, dy);
        let start = t.fixture.rt.take_drag_out();
        let start = start.unwrap_or_else(|| panic!("no drag by {dx}, {dy}"));
        frames(&mut t.fixture.rt, 1);
        let end = rune::DragOutcome::Cancelled;
        t.fixture.rt.finish_drag_out(start.path, end);
        frames(&mut t.fixture.rt, 2);
        assert!(!right(&t.fixture.rt).dragging, "by {dx}, {dy}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_native_drag_dropped_inside_moves_or_copies_like_an_internal_one() {
    let Some(mut t) = StagedDrag::open() else {
        return;
    };
    let copy = t.stage();
    let folder = t.row("sub");
    let start = |t: &mut StagedDrag| {
        t.pull();
        let start = t.fixture.rt.take_drag_out().expect("a native drag");
        frames(&mut t.fixture.rt, 1);
        start.path
    };

    // Into the other pane: a copy through the transfer queue.
    let path = start(&mut t);
    let rt = &mut t.fixture.rt;
    let list = rt.find(&left(rt).list_key()).unwrap();
    rt.drag_files(vec![copy.clone()], Some(list));
    frames(rt, 2);
    assert!(left(rt).drop_target.is_some());
    assert!(left(rt).external_hover.is_none());
    assert!(rt.find("native-drag-chip").is_some());
    rt.drop_files(vec![copy.clone()], Some(list));
    rt.finish_drag_out(path, rune::DragOutcome::Copied);
    frames(rt, 2);
    assert!(rt.find("native-drag-chip").is_none());
    let copied = t.local.path().join("report.txt");
    settle(rt, |_| copied.exists());
    assert_eq!(fs::read_to_string(&copied).unwrap(), "report");
    settle(rt, |app| {
        files_of(app).remote.as_ref().unwrap().location.is_none()
    });

    // Out of the window and back, onto a folder of its own pane: a move of
    // the remote file, and the staged copy is not uploaded.
    let path = start(&mut t);
    let rt = &mut t.fixture.rt;
    rt.drag_files(vec![copy.clone()], Some(list));
    frames(rt, 1);
    rt.drag_files_leave();
    frames(rt, 1);
    assert!(left(rt).drop_target.is_none());
    rt.drag_files(vec![copy.clone()], Some(folder));
    frames(rt, 2);
    let target = right(rt).drop_target.as_ref().expect("a folder target");
    assert_eq!(target.folder, t.remote.path().join("sub"));
    assert!(right(rt).spring.is_some());
    // Rune can report the end of the drag before its drop.
    rt.finish_drag_out(path, rune::DragOutcome::Copied);
    frames(rt, 2);
    assert!(right(rt).drop_target.is_none() && !right(rt).dragging);
    rt.drop_files(vec![copy.clone()], Some(folder));
    let moved = t.remote.path().join("sub/report.txt");
    let source = t.remote.path().join("report.txt");
    // Without an exclusive rename the move links, then unlinks.
    settle(rt, |_| moved.exists() && !source.exists());
    assert_eq!(names(t.remote.path()), ["sub"]);
    assert_eq!(names(&t.remote.path().join("sub")), ["report.txt"]);
}

#[cfg(target_os = "linux")]
#[test]
fn staged_files_count_as_our_drag_only_while_it_lasts() {
    let Some(mut t) = StagedDrag::open() else {
        return;
    };
    let copy = t.stage();
    let own = |t: &StagedDrag, paths: &[PathBuf]| files_of(&t.fixture.rt.state).is_own_drag(paths);
    assert!(!own(&t, std::slice::from_ref(&copy)));
    t.pull();
    assert!(t.fixture.rt.take_drag_out().is_some());
    frames(&mut t.fixture.rt, 1);
    assert!(own(&t, std::slice::from_ref(&copy)));
    assert!(!own(&t, &[copy.clone(), "/etc/hosts".into()]));
    assert!(!own(&t, &[]));
    // The end of the drag never reached its row: the pointer coming back does.
    let (x, y) = t.row("sub");
    t.fixture.rt.pointer_move(x, y);
    frames(&mut t.fixture.rt, 2);
    assert!(!files_of(&t.fixture.rt.state).dragging_natively());
    assert!(!right(&t.fixture.rt).dragging);
    // Its drop may still be on its way, but not for long.
    assert!(own(&t, std::slice::from_ref(&copy)));
    std::thread::sleep(Duration::from_millis(1050));
    assert!(!own(&t, &[copy]));
}

#[cfg(target_os = "linux")]
#[test]
fn a_drag_leaving_the_window_unstaged_says_why() {
    let Some(mut t) = StagedDrag::open() else {
        return;
    };
    let source = t.remote.path().join("report.txt");
    for (too_large, message) in [(false, "Preparing"), (true, "Files over 2")] {
        let source = source.clone();
        t.pull();
        frames(&mut t.fixture.rt, 1);
        update(&mut t.fixture.rt, false, move |pane, _| {
            pane.block_drag_for_test(&source, too_large);
        });
        t.fixture.rt.update(|s: &mut App, _| s.ws.files_blurred());
        t.fixture.rt.window_focus(false);
        frames(&mut t.fixture.rt, 3);
        let transfers = &files_of(&t.fixture.rt.state).transfers;
        let shown = if too_large {
            transfers.error.as_deref()
        } else {
            transfers.notice()
        };
        assert!(
            shown.is_some_and(|text| text.contains(message)),
            "{shown:?}"
        );
        assert!(!right(&t.fixture.rt).dragging);
        t.fixture.rt.window_focus(true);
        frames(&mut t.fixture.rt, 1);
    }
}

#[test]
fn a_terminal_here_command_quotes_the_posix_folder() {
    let command = terminal_here_command(Path::new("/srv/it's a dir")).unwrap();
    assert!(command.ends_with(r"sh '/srv/it'\''s a dir'"), "{command}");
    assert!(terminal_here_command(Path::new("/srv/a\nb")).is_err());
}

#[test]
fn runs_files_with_an_execute_bit_or_a_sh_name() {
    assert!(runnable(Some(0o100755), "tool"));
    assert!(runnable(Some(0o100010), "x"));
    assert!(runnable(Some(0o100644), "deploy.sh"));
    assert!(runnable(None, "deploy.sh"));
    assert!(!runnable(Some(0o100644), "notes.txt"));
    assert!(!runnable(None, "notes"));
}

#[test]
fn resizing_a_column_never_sorts_by_its_header() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a"), "1").unwrap();
    let Some((mut fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    let sort = left(rt).tree.sort;
    let handle = format!("{}/resize/{}", left(rt).key(), SortColumn::Size as u32);
    let (x, y) = rt.find(&handle).unwrap();
    let before = rt.state.ws.files_layout.settings.left.widths.size;
    rt.pointer_down(x, y);
    rt.pointer_move(x - 40., y);
    frames(rt, 1);
    rt.pointer_up(x - 40., y);
    frames(rt, 2);
    assert_eq!(
        rt.state.ws.files_layout.settings.left.widths.size,
        before + 40.
    );
    assert_eq!(left(rt).tree.sort, sort);
    let (x, y) = rt.find(&handle).unwrap();
    for _ in 0..2 {
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        frames(rt, 1);
    }
    assert_eq!(rt.state.ws.files_layout.settings.left.widths.size, before);
    assert_eq!(left(rt).tree.sort, sort);
}

// Drops.

/// Fails when anything in a pane's list is leaving. Returns the top left
/// corner of the list and what is in it.
fn assert_none_leaving(
    rt: &Runtime<App>,
    pane: &Pane,
    when: &str,
) -> ([f32; 2], Vec<rune::ElementInfo>) {
    let mut elements = rt.elements();
    let list = elements
        .iter()
        .find(|e| e.key.as_deref() == Some(pane.list_key().as_str()))
        .unwrap();
    let (path, [x, y, ..]) = (list.path.clone(), list.rect);
    elements.retain(|e| e.path.starts_with(&path));
    let ghosts: Vec<_> = elements
        .iter()
        .filter(|e| e.exiting && e.opacity > 0.)
        .map(|e| (e.path.as_str(), e.text.as_deref(), e.rect))
        .collect();
    assert!(ghosts.is_empty(), "{when}: {ghosts:#?}");
    ([x, y], elements)
}

/// The same, and every row's name is drawn once, at its own place.
fn assert_no_ghosts(rt: &Runtime<App>, left_pane: bool, when: &str) {
    let pane = if left_pane { left(rt) } else { right(rt) };
    let (list, elements) = assert_none_leaving(rt, pane, when);
    for (index, row) in pane.tree.rows.iter().enumerate() {
        // "Loading…" has the path of the folder above it.
        if row.entry().is_none() {
            continue;
        }
        let name = row.path().file_name().unwrap().to_str().unwrap();
        let drawn: Vec<_> = elements
            .iter()
            .filter(|e| e.text.as_deref() == Some(name))
            .map(|e| e.rect)
            .collect();
        assert_eq!(drawn.len(), 1, "{when}: {name} at {drawn:?}");
        let top = list[1] + index as f32 * ROW_HEIGHT - pane.scroll_y;
        let [x, y, ..] = drawn[0];
        assert!(
            y >= top - 0.5 && y < top + ROW_HEIGHT,
            "{when}: {name} at y {y}, row {top}"
        );
        assert!(x < list[0] + 120., "{when}: {name} at x {x}");
    }
}

/// A folder like the reported one, a second one and a file.
fn drop_tree() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for name in ["cmd", "internal", "scripts", "web"] {
        fs::create_dir_all(dir.path().join("app").join(name)).unwrap();
    }
    fs::create_dir(dir.path().join("other")).unwrap();
    fs::write(dir.path().join("zero.txt"), "").unwrap();
    dir
}

/// Every frame of a fast sweep in and out of folders, for one that is
/// closed, springs open under the pointer and stays open.
#[test]
fn a_fast_drag_over_folders_leaves_no_copies() {
    let dir = drop_tree();
    let Some((mut fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    let file = row_point(rt, "zero.txt", 60.);
    let app = row_point(rt, "app", 60.);
    let other = row_point(rt, "other", 60.);
    let below = (file.0, file.1 + 200.);
    drag(rt, file, (0., 60.));
    assert!(left(rt).dragging);
    let sweep = |rt: &mut Runtime<App>, when: &str| {
        for (x, y) in [app, below, app, other, file, app, other, below, app, below] {
            rt.pointer_move(x, y);
            // A slow machine can take longer than it takes a folder to open.
            rt.state.ws.files_mut("a").unwrap().left_mut().spring = None;
            for _ in 0..3 {
                rt.frame(1. / 60.);
                assert_no_ghosts(rt, true, when);
            }
        }
        for _ in 0..20 {
            rt.frame(1. / 60.);
            assert_no_ghosts(rt, true, when);
        }
    };
    sweep(rt, "closed");
    // Rest on the folder until it springs open, then leave at once.
    rt.pointer_move(app.0, app.1);
    settle(rt, |app| {
        let rows = &files_of(app).local.tree.rows;
        rows.iter()
            .any(|row| row.path().ends_with("app/web") && row.entry().is_some())
    });
    assert_no_ghosts(rt, true, "sprung open");
    sweep(rt, "open");
    rt.cancel_pointer();
    frames(rt, 2);
    assert_no_ghosts(rt, true, "cancelled");
    assert!(dir.path().join("zero.txt").exists());
}

/// The line that reads "Loading…" goes at once when the folder's items take
/// its place, also in a frame that something else animates.
#[test]
fn an_opened_folder_leaves_no_copy_of_its_loading_line() {
    let dir = drop_tree();
    let Some((mut fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    let app: Arc<Path> = dir.path().join("app").into();
    rt.update(move |s: &mut App, tx| {
        let files = s.ws.files_mut("a").unwrap();
        files.left_mut().set_expanded(app, true, tx);
    });
    let loading = |rt: &Runtime<App>| left(rt).tree.rows.iter().any(|row| row.entry().is_none());
    assert!(loading(rt));
    let start = Instant::now();
    while loading(rt) {
        assert!(start.elapsed() < Duration::from_secs(5), "timed out");
        rt.update(|_, tx| tx.animated());
        rt.frame(1. / 60.);
        assert_none_leaving(rt, left(rt), "listing");
    }
}

/// The same for files dragged in from another app.
#[cfg(target_os = "linux")]
#[test]
fn a_fast_drag_from_outside_leaves_no_copies() {
    let (local, remote) = (tempfile::tempdir().unwrap(), drop_tree());
    fs::write(local.path().join("in.txt"), "").unwrap();
    let Some(mut fixture) = open(local.path(), remote.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    let at = |rt: &Runtime<App>, name: &str| {
        let key = right(rt).row_key(&remote.path().join(name));
        rt.find(&format!("{key}/name")).unwrap()
    };
    let (app, other) = (at(rt, "app"), at(rt, "other"));
    let below = (app.0, app.1 + 200.);
    let paths = vec![local.path().join("in.txt")];
    let mut entered = false;
    for point in [app, below, app, other, below, other, app, below] {
        rt.drag_files(paths.clone(), Some(point));
        for _ in 0..3 {
            rt.frame(1. / 60.);
            assert_no_ghosts(rt, false, "from outside");
        }
        entered |= right(rt).external_hover.is_some();
    }
    assert!(entered, "the pane saw the drag");
    rt.drag_files_leave();
    frames(rt, 2);
    assert_no_ghosts(rt, false, "left");
}

/// The row and the question name the file with its hidden characters written
/// out, and what goes is that file, not the one really called so.
#[cfg(unix)]
#[test]
fn a_name_with_hidden_characters_is_shown_whole_and_deleted_as_it_is() {
    let (_dir, local, remote) = sides();
    let (name, shown) = ("a\u{202e}gpj\n.sh", r"a\u{202e}gpj\u{a}.sh");
    for name in [name, shown] {
        fs::write(remote.join(name), "").unwrap();
    }
    let Some(mut f) = open(&local, &remote) else {
        return;
    };
    let rt = &mut f.rt;
    let drawn = |rt: &Runtime<App>, text: &str| {
        let elements = rt.elements();
        elements
            .iter()
            .filter(|e| e.text.as_deref() == Some(text))
            .count()
    };
    assert_eq!((drawn(rt, shown), drawn(rt, name)), (2, 0));
    select(rt, false, &[name]);
    update(rt, false, |pane, _| pane.delete_selected());
    assert_eq!(drawn(rt, &format!("Delete “{shown}” from a?")), 1);
    rt.click("confirm-delete");
    settle(rt, |app| {
        files_of(app).remote.as_ref().unwrap().tree.rows.len() == 1
    });
    assert_eq!(names(&remote), [shown]);
}

// Filter, copy button and sources.

fn shown(rt: &Runtime<App>, left_pane: bool) -> Vec<String> {
    let pane = if left_pane { left(rt) } else { right(rt) };
    pane.tree
        .rows
        .iter()
        .filter_map(|row| Some(row.entry()?.name.to_string_lossy().into_owned()))
        .collect()
}

fn drawn(rt: &Runtime<App>, text: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.text.as_deref() == Some(text))
}

#[test]
fn typing_filters_the_list_and_only_what_shows_is_copied_or_deleted() {
    let (_dir, local, remote) = sides();
    for name in ["angle.txt", "nginx.conf", "notes.txt", "Ring.log"] {
        fs::write(local.join(name), name).unwrap();
    }
    let Some(mut fixture) = open(&local, &remote) else {
        return;
    };
    let rt = &mut fixture.rt;
    press(rt, Key::Command('a'), secondary());
    assert_eq!(left(rt).tree.selected.len(), 4);
    type_text(rt, "n");
    type_text(rt, "g");
    assert_eq!(shown(rt, true), ["angle.txt", "nginx.conf", "Ring.log"]);
    assert!(drawn(rt, "ng") && drawn(rt, "3 matches · 3 selected"));
    assert_no_ghosts(rt, true, "filtered");
    // Space and Alt type nothing. Option types characters on macOS.
    type_text(rt, " ");
    if !cfg!(target_os = "macos") {
        press(rt, Key::Text("x".into()), Mods::ALT);
    }
    assert_eq!(left(rt).tree.filter().unwrap().text(), "ng");

    press(rt, Key::Function(5), Mods::NONE);
    let copied = remote.clone();
    settle(rt, move |_| names(&copied).len() == 3);
    assert_eq!(names(&remote), ["Ring.log", "angle.txt", "nginx.conf"]);

    if !cfg!(target_os = "macos") {
        press(rt, Key::Delete, Mods::NONE);
        let paths = files_of(&rt.state)
            .transfers
            .deletion
            .as_ref()
            .unwrap()
            .paths
            .clone();
        assert_eq!(
            paths,
            ["angle.txt", "nginx.conf", "Ring.log"].map(|name| local.join(name))
        );
        rt.click("cancel-delete");
        frames(rt, 2);
        assert_eq!(rt.focused_key(), Some(left(rt).list_key()));
    }

    // Backspace and an input method write it too.
    press(rt, Key::Backspace, Mods::NONE);
    assert_eq!(shown(rt, true).len(), 4);
    rt.ime(rune::Ime::Preedit("ó".into(), None, Vec::new()));
    frames(rt, 2);
    assert!(drawn(rt, "nó"));
    assert_eq!(shown(rt, true).len(), 4);
    rt.ime(rune::Ime::Commit("otes".into()));
    frames(rt, 2);
    assert_eq!(shown(rt, true), ["notes.txt"]);
    assert_eq!(selected(rt), ["notes.txt"], "the first match");
    press(rt, Key::Escape, Mods::NONE);
    assert_eq!(shown(rt, true).len(), 4);
    assert_eq!(selected(rt), ["notes.txt"]);
    // Without a filter Backspace is nobody's.
    press(rt, Key::Backspace, Mods::NONE);
    assert!(left(rt).tree.filter().is_none());
}

#[test]
fn escape_clears_the_filter_before_the_cut() {
    let _clipboard = clipboard();
    let dir = files_in(2);
    let Some((mut fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    select(rt, true, &["001.txt"]);
    press(rt, Key::Command('x'), secondary());
    type_text(rt, "0");
    press(rt, Key::Escape, Mods::NONE);
    assert!(left(rt).tree.filter().is_none() && cut_paths(rt).is_some());
    press(rt, Key::Escape, Mods::NONE);
    assert_eq!(cut_paths(rt), None);
}

#[test]
fn a_filter_ends_with_its_folder_and_shows_what_is_created() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("docs")).unwrap();
    fs::write(dir.path().join("a.txt"), "").unwrap();
    let Some((mut fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    // The rename field takes what is typed in it.
    select(rt, true, &["a.txt"]);
    press(rt, Key::Enter, Mods::NONE);
    type_text(rt, "b");
    assert_eq!(left(rt).rename.as_ref().unwrap().input.text, "b.txt");
    assert!(left(rt).tree.filter().is_none());
    press(rt, Key::Escape, Mods::NONE);

    type_text(rt, "zz");
    assert!(shown(rt, true).is_empty() && drawn(rt, "No names match"));
    let mut new_folder = secondary();
    new_folder.shift = true;
    press(rt, Key::Command('n'), new_folder);
    settle(rt, |app| files_of(app).left().rename.is_some());
    assert!(left(rt).tree.filter().is_none());
    press(rt, Key::Escape, Mods::NONE);

    type_text(rt, "do");
    press(rt, Key::Down, secondary());
    settle(rt, |app| files_of(app).left().root().ends_with("docs"));
    assert!(left(rt).tree.filter().is_none());
}

#[test]
fn the_copy_button_names_where_the_selection_goes() {
    let (_dir, local, remote) = sides();
    fs::write(local.join("a.txt"), "a").unwrap();
    fs::write(remote.join("b.txt"), "b").unwrap();
    let Some(mut fixture) = open(&local, &remote) else {
        return;
    };
    let rt = &mut fixture.rt;
    assert!(rt.find("pane-left/copy-other").is_none());
    select(rt, true, &["a.txt"]);
    assert!(drawn(rt, "Copy to Alpha") && drawn(rt, "F5"));
    select(rt, false, &["b.txt"]);
    assert!(drawn(rt, "Copy to Local"));
    // Both selections can be copied, whichever pane has the focus.
    rt.click("pane-left/copy-other");
    let copied = remote.join("a.txt");
    settle(rt, move |_| copied.exists());
    assert_eq!(rt.focused_key(), Some(left(rt).list_key()));
    // Not into a pane that is still connecting.
    update(rt, true, |pane, _| pane.left_waiting = true);
    assert!(rt.find("pane-right/copy-other").is_none());
    assert!(rt.find("left-source").is_some());
}

#[test]
fn the_right_panes_source_selects_another_open_server() {
    let (_dir, local, remote) = sides();
    let Some(mut fixture) = open(&local, &remote) else {
        return;
    };
    let session = fixture._sftp.session.clone();
    let rt = &mut fixture.rt;
    press(rt, Key::Tab, Mods::NONE);
    press(rt, Key::Text("l".into()), Mods::ALT);
    assert!(!right(rt).source_menu, "there is nothing to choose");
    rt.update(move |s: &mut App, _| {
        s.ws.servers.push(server("b", "Bravo", false));
        s.ws.servers.push(server("c", "Charlie", false));
        let files = s.ws.new_files("b", "Bravo", session.clone(), remote);
        let connection = connected(&session, SessionView::Files, files);
        s.ws.connections.insert("b".into(), connection);
    });
    frames(rt, 2);
    press(rt, Key::Text("l".into()), Mods::ALT);
    assert_eq!(rt.focused_key().as_deref(), Some("right-source-option/0"));
    assert!(rt.find("right-source-option/2").is_none(), "only open ones");
    press(rt, Key::Down, Mods::NONE);
    press(rt, Key::Enter, Mods::NONE);
    assert_eq!(rt.state.ws.selected.as_deref(), Some("b"));
    assert!(!right(rt).source_menu);
    assert_eq!(rt.focused_key().as_deref(), Some("pane-right/list"));
}

/// What leaves the bar of a narrow pane is in its menu.
#[test]
fn a_narrow_pane_moves_buttons_to_its_menu() {
    let dir = files_in(1);
    let Some((mut fixture, _remote)) = open_local(dir.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    let present = |rt: &Runtime<App>| {
        ["back", "forward", "up", "hidden", "refresh"]
            .map(|name| rt.find(&format!("pane-left/{name}")).is_some())
    };
    for (width, buttons) in [
        (1100., [true; 5]),
        (980., [true, false, true, false, true]),
        (640., [true, false, true, false, false]),
    ] {
        rt.set_viewport((width, 420.), 1.);
        frames(rt, 3);
        assert_eq!(present(rt), buttons, "{width}: {}", left(rt).width);
        assert!(
            left(rt).path_width >= 60.,
            "{width}: {}",
            left(rt).path_width
        );
        update(rt, true, |pane, tx| pane.open_menu(None, 300., 100., tx));
        assert_eq!(drawn(rt, "Forward"), !buttons[1]);
        assert!(drawn(rt, "Show Hidden Files") && drawn(rt, "Refresh"));
        press(rt, Key::Escape, Mods::NONE);
    }
}

#[test]
#[ignore = "50k entry filter benchmark"]
fn benchmark_filter() {
    let directory = tempfile::tempdir().unwrap();
    for index in 0..50_000 {
        fs::File::create(directory.path().join(format!("File{index}.txt"))).unwrap();
    }
    let Some((mut fixture, _remote)) = open_local(directory.path()) else {
        return;
    };
    let rt = &mut fixture.rt;
    press(rt, Key::Command('a'), secondary());
    for text in ["f", "i", "l", "4", "9"] {
        let start = Instant::now();
        type_text(rt, text);
        eprintln!(
            "perf type {text:?}, two frames: {:.2} ms, {} rows",
            start.elapsed().as_secs_f64() * 1000.,
            left(rt).tree.rows.len()
        );
    }
    let start = Instant::now();
    frames(rt, 2);
    eprintln!(
        "perf idle, two frames: {:.2} ms",
        start.elapsed().as_secs_f64() * 1000.
    );
    let start = Instant::now();
    press(rt, Key::Escape, Mods::NONE);
    eprintln!(
        "perf clear: {:.2} ms",
        start.elapsed().as_secs_f64() * 1000.
    );
}
