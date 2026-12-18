//! Cut (Ctrl/Cmd+X) then Paste moves files on the same filesystem.
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
};

use gpui::{Entity, TestAppContext, VisualTestContext};

use super::*;
#[cfg(unix)]
use crate::transfers_view::Transfers;
use crate::{components::text_input, pane::bind_keys, tree::Selection};

pub(crate) fn pane(source: Source, root: &Path, cx: &mut Context<Pane>) -> Pane {
    Pane::new(
        source,
        root.to_owned(),
        Rc::new(RefCell::new(HashMap::new())),
        Rc::new(Cell::new(false)),
        cx.focus_handle(),
        cx.focus_handle(),
        cx,
    )
}

pub(crate) fn bind(cx: &mut TestAppContext) {
    cx.update(|cx| {
        text_input::bind_keys(cx);
        bind_keys(cx);
        cx.set_global(FinderClipboard::default());
    });
}

/// One local pane, rendered in its own window but not wired to a transfer queue.
fn open_local<'a>(
    root: &Path,
    cx: &'a mut TestAppContext,
) -> (Entity<Pane>, &'a mut VisualTestContext) {
    bind(cx);
    let root = root.to_owned();
    let (pane, cx) = cx.add_window_view(|window, cx| {
        let mut pane = pane(Source::Local, &root, cx);
        pane.start(window, cx);
        pane
    });
    cx.run_until_parked();
    (pane, cx)
}

/// An SFTP session served by the system `sftp-server` over a socket pair.
/// It exercises the same SFTP path as a remote server without sshd.
#[cfg(unix)]
pub(crate) struct SftpServer {
    pub(crate) session: vela_core::Session,
    child: std::process::Child,
}

#[cfg(unix)]
impl SftpServer {
    pub(crate) fn start() -> Option<Self> {
        use std::{os::fd::OwnedFd, process::Stdio};
        let Some(program) = [
            "/usr/lib/ssh/sftp-server",
            "/usr/lib/openssh/sftp-server",
            "/usr/libexec/sftp-server",
            "/usr/libexec/openssh/sftp-server",
        ]
        .into_iter()
        .map(Path::new)
        .find(|path| path.exists()) else {
            eprintln!("skipped: no sftp-server");
            return None;
        };
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let child = std::process::Command::new(program)
            .stdin(Stdio::from(OwnedFd::from(theirs.try_clone().unwrap())))
            .stdout(Stdio::from(OwnedFd::from(theirs)))
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .build()
            .unwrap();
        let handle = runtime.handle().clone();
        // This thread drives the socket's I/O for the session's worker.
        std::thread::spawn(move || runtime.block_on(std::future::pending::<()>()));
        ours.set_nonblocking(true).unwrap();
        let session = handle
            .block_on(async move {
                let (reader, writer) = tokio::net::UnixStream::from_std(ours)?.into_split();
                vela_core::Session::from_stream(reader, writer, None).await
            })
            .unwrap();
        Some(Self { session, child })
    }
}

#[cfg(unix)]
impl Drop for SftpServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(unix)]
pub(crate) struct Pair<'a> {
    pub(crate) left: Entity<Pane>,
    pub(crate) right: Entity<Pane>,
    pub(crate) transfers: Entity<Transfers>,
    pub(crate) cx: &'a mut VisualTestContext,
}

/// Two wired panes, as in a server view. The left one is rendered and takes keys.
#[cfg(unix)]
pub(crate) fn open_pair<'a>(
    (left_source, left_root): (Source, &Path),
    (right_source, right_root): (Source, &Path),
    server: &SftpServer,
    cx: &'a mut TestAppContext,
) -> Pair<'a> {
    bind(cx);
    cx.executor().allow_parking();
    let left_root = left_root.to_owned();
    let (left, cx) = cx.add_window_view(|_, cx| pane(left_source, &left_root, cx));
    let session = server.session.clone();
    let (right, transfers) = cx.update(|window, cx| {
        let transfers = cx.new(|cx| Transfers::new(session, cx));
        let right = cx.new(|cx| pane(right_source, right_root, cx));
        left.update(cx, |pane, cx| {
            pane.wire(right.downgrade(), transfers.clone());
            pane.start(window, cx);
        });
        right.update(cx, |pane, cx| {
            pane.wire(left.downgrade(), transfers.clone());
            pane.start(window, cx);
        });
        (right, transfers)
    });
    let pair = Pair {
        left,
        right,
        transfers,
        cx,
    };
    let (left, right) = (pair.left.clone(), pair.right.clone());
    wait_until(pair.cx, |cx| {
        [&left, &right]
            .iter()
            .all(|pane| pane.read_with(cx, |pane, _| pane.tree.count > 0))
    });
    pair
}

/// Waits for work on the session's worker thread to reach the panes.
#[cfg(unix)]
pub(crate) fn wait_until(
    cx: &mut VisualTestContext,
    mut done: impl FnMut(&mut VisualTestContext) -> bool,
) {
    for _ in 0..500 {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("timed out");
}

pub(crate) fn select(pane: &Entity<Pane>, name: &str, cx: &mut VisualTestContext) {
    pane.update_in(cx, |pane, window, cx| {
        let index = pane
            .tree
            .rows
            .iter()
            .position(|row| row.path().file_name() == Some(name.as_ref()))
            .unwrap_or_else(|| panic!("no row {name}"));
        pane.tree.select(index, Selection::Single);
        pane.list_focus.focus(window, cx);
        cx.notify();
    });
}

fn cut_paths(cx: &mut VisualTestContext) -> Option<Vec<PathBuf>> {
    cx.update(|_, cx| pending_cut(cx).map(|cut| cut.paths.to_vec()))
}

#[cfg(unix)]
fn paste(pane: &Entity<Pane>, cx: &mut VisualTestContext) {
    pane.update_in(cx, |pane, window, cx| pane.finder_paste(window, cx));
}

/// Forwards remote moves to the pane, as the workspace does once no edit blocks them.
#[cfg(unix)]
fn forward_moves(pane: &Entity<Pane>, cx: &mut VisualTestContext) {
    let moves = Rc::new(RefCell::new(Vec::new()));
    let sink = moves.clone();
    cx.update(|_, cx| {
        cx.subscribe(pane, move |_, event: &MoveFiles, _| {
            sink.borrow_mut()
                .push((event.sources.clone(), event.folder.clone()));
        })
        .detach();
    });
    let target = pane.clone();
    cx.update(|window, cx| {
        window
            .spawn(cx, async move |cx| {
                loop {
                    let next = moves.borrow_mut().pop();
                    if let Some((sources, folder)) = next {
                        let _ = target.update_in(cx, |pane, window, cx| {
                            pane.move_files(
                                MoveFiles {
                                    sources,
                                    folder,
                                    also_refresh: None,
                                },
                                window,
                                cx,
                            )
                        });
                    }
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(5))
                        .await;
                }
            })
            .detach();
    });
}

#[test]
fn paste_rules_follow_drag_moves() {
    let paths = |list: &[&str]| list.iter().map(PathBuf::from).collect::<Vec<_>>();
    let root = Path::new("/r");
    assert_eq!(
        cut_paste(false, true, &paths(&["/r/a"]), root),
        CutPaste::OtherFilesystem { from_local: true }
    );
    assert_eq!(
        cut_paste(true, false, &paths(&["/r/dir"]), Path::new("/r/dir")),
        CutPaste::IntoItself
    );
    assert_eq!(
        cut_paste(
            true,
            false,
            &paths(&["/r/a", "/r/dir"]),
            Path::new("/r/dir/sub")
        ),
        CutPaste::IntoItself
    );
    assert_eq!(
        cut_paste(true, false, &paths(&["/r/a", "/r/b"]), root),
        CutPaste::SameFolder
    );
    assert_eq!(
        cut_paste(
            true,
            false,
            &paths(&["/r/a", "/r/dir/b"]),
            Path::new("/r/dir")
        ),
        CutPaste::Move
    );
    assert_eq!(cut_notice(&CutPaste::Move), None);
    assert_eq!(cut_notice(&CutPaste::SameFolder), None);
    assert_eq!(
        cut_notice(&CutPaste::OtherFilesystem { from_local: false }),
        Some("Cut files can only be moved within the same server. Use Copy to copy them here.")
    );
}

#[gpui::test]
async fn cut_dims_the_selection_and_publishes_only_text(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "a").unwrap();
    fs::write(dir.path().join("b.txt"), "b").unwrap();
    let (pane, cx) = open_local(dir.path(), cx);
    select(&pane, "a.txt", cx);
    cx.simulate_keystrokes("secondary-x");

    let a = dir.path().join("a.txt");
    assert_eq!(cut_paths(cx), Some(vec![a.clone()]));
    let rows = pane.update(cx, |pane, cx| pane.cut_rows(cx)).unwrap();
    assert!(rows.contains(&a) && !rows.contains(&dir.path().join("b.txt")));
    let item = cx.read_from_clipboard().unwrap();
    assert_eq!(item.text().as_deref(), a.to_str());
    assert!(item.entries.iter().all(|entry| matches!(
        entry,
        ClipboardEntry::String(string)
            if string.metadata.as_deref().is_some_and(|token| token.starts_with("vela-cut:"))
    )));
}

#[gpui::test]
async fn escape_in_the_list_clears_the_cut(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "a").unwrap();
    let (pane, cx) = open_local(dir.path(), cx);
    select(&pane, "a.txt", cx);
    cx.simulate_keystrokes("secondary-x");
    assert!(cut_paths(cx).is_some());
    cx.simulate_keystrokes("escape");
    assert_eq!(cut_paths(cx), None);
    assert!(pane.update(cx, |pane, cx| pane.cut_rows(cx)).is_none());
}

#[gpui::test]
async fn cut_in_the_rename_field_cuts_text(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "a").unwrap();
    let (pane, cx) = open_local(dir.path(), cx);
    pane.update_in(cx, |pane, window, cx| pane.dev_state("rename", window, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("secondary-x");
    assert_eq!(cut_paths(cx), None);
    assert_eq!(
        cx.read_from_clipboard().unwrap().text().as_deref(),
        Some("a")
    );
}

#[gpui::test]
async fn a_listing_without_the_cut_items_clears_the_cut(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "a").unwrap();
    fs::write(dir.path().join("b.txt"), "b").unwrap();
    let (pane, cx) = open_local(dir.path(), cx);
    pane.update_in(cx, |pane, _, cx| {
        pane.tree.select_all();
        pane.finder_cut(cx);
    });
    fs::remove_file(dir.path().join("a.txt")).unwrap();
    pane.update_in(cx, |pane, window, cx| pane.refresh(window, cx));
    cx.run_until_parked();
    assert_eq!(cut_paths(cx), Some(vec![dir.path().join("b.txt")]));

    fs::remove_file(dir.path().join("b.txt")).unwrap();
    pane.update_in(cx, |pane, window, cx| pane.refresh(window, cx));
    cx.run_until_parked();
    assert_eq!(cut_paths(cx), None);
}

#[cfg(unix)]
#[gpui::test]
async fn paste_moves_local_files_and_rejects_a_folder_into_itself(cx: &mut TestAppContext) {
    let Some(server) = SftpServer::start() else {
        return;
    };
    let fixture = tempfile::tempdir().unwrap();
    let (local, remote) = (fixture.path().join("local"), fixture.path().join("remote"));
    fs::create_dir_all(local.join("dir")).unwrap();
    fs::create_dir_all(&remote).unwrap();
    fs::write(local.join("a.txt"), "a").unwrap();
    fs::write(local.join("b.txt"), "b").unwrap();
    fs::write(remote.join("r.txt"), "r").unwrap();
    let Pair {
        left,
        transfers,
        cx,
        ..
    } = open_pair(
        (Source::Local, &local),
        (Source::Remote(server.session.clone()), &remote),
        &server,
        cx,
    );

    select(&left, "a.txt", cx);
    cx.simulate_keystrokes("secondary-x");
    select(&left, "dir", cx);
    cx.simulate_keystrokes("secondary-v");
    wait_until(cx, |_| local.join("dir/a.txt").exists());
    assert!(!local.join("a.txt").exists());
    assert_eq!(cut_paths(cx), None);

    // The same folder: nothing to move, and the cut is spent.
    select(&left, "b.txt", cx);
    cx.simulate_keystrokes("secondary-x");
    cx.simulate_keystrokes("secondary-v");
    cx.run_until_parked();
    assert!(local.join("b.txt").exists());
    assert_eq!(cut_paths(cx), None);

    // A folder into itself is refused and stays cut.
    select(&left, "dir", cx);
    cx.simulate_keystrokes("secondary-x");
    cx.simulate_keystrokes("secondary-v");
    cx.run_until_parked();
    assert!(local.join("dir/a.txt").exists());
    assert_eq!(cut_paths(cx), Some(vec![local.join("dir")]));
    assert_eq!(
        transfers
            .read_with(cx, |queue, _| queue.notice().map(str::to_owned))
            .as_deref(),
        Some("A folder can't be moved into itself")
    );
}

#[cfg(unix)]
#[gpui::test]
async fn paste_on_another_filesystem_keeps_the_originals(cx: &mut TestAppContext) {
    let Some(server) = SftpServer::start() else {
        return;
    };
    let fixture = tempfile::tempdir().unwrap();
    let (local, remote) = (fixture.path().join("local"), fixture.path().join("remote"));
    fs::create_dir_all(&local).unwrap();
    fs::create_dir_all(&remote).unwrap();
    fs::write(local.join("a.txt"), "a").unwrap();
    fs::write(remote.join("r.txt"), "r").unwrap();
    let Pair {
        left,
        right,
        transfers,
        cx,
    } = open_pair(
        (Source::Local, &local),
        (Source::Remote(server.session.clone()), &remote),
        &server,
        cx,
    );
    select(&left, "a.txt", cx);
    cx.simulate_keystrokes("secondary-x");
    paste(&right, cx);
    cx.run_until_parked();

    assert!(local.join("a.txt").exists() && !remote.join("a.txt").exists());
    assert_eq!(cut_paths(cx), Some(vec![local.join("a.txt")]));
    assert_eq!(
        transfers
            .read_with(cx, |queue, _| queue.notice().map(str::to_owned))
            .as_deref(),
        Some("Cut files can only be moved within this computer. Use Copy to copy them here.")
    );
}

#[cfg(unix)]
#[gpui::test]
async fn remote_cut_moves_into_another_pane_of_the_same_server(cx: &mut TestAppContext) {
    let Some(server) = SftpServer::start() else {
        return;
    };
    let fixture = tempfile::tempdir().unwrap();
    let (one, two) = (fixture.path().join("one"), fixture.path().join("two"));
    fs::create_dir_all(one.join("sub")).unwrap();
    fs::create_dir_all(&two).unwrap();
    fs::write(one.join("f.txt"), "f").unwrap();
    fs::write(one.join("sub/g.txt"), "g").unwrap();
    fs::write(two.join("t.txt"), "t").unwrap();
    let session = Source::Remote(server.session.clone());
    let Pair {
        left, right, cx, ..
    } = open_pair((session.clone(), &one), (session, &two), &server, cx);
    forward_moves(&right, cx);
    // The workspace refreshes every pane that shows the same server.
    let peer = left.downgrade();
    cx.update(|window, cx| {
        let handle = window.window_handle();
        cx.subscribe(&right, move |_, changed: &crate::pane::FilesChanged, cx| {
            let changed = crate::pane::FilesChanged(changed.0.clone());
            let peer = peer.clone();
            let _ = handle.update(cx, |_, window, cx| {
                let _ = peer.update(cx, |pane, cx| pane.refresh_peer(&changed, window, cx));
            });
        })
        .detach();
    });

    left.update_in(cx, |pane, _, cx| {
        pane.tree.select_all();
        pane.finder_cut(cx);
    });
    paste(&right, cx);
    wait_until(cx, |_| {
        two.join("f.txt").exists() && two.join("sub/g.txt").exists()
    });
    assert!(!one.join("f.txt").exists() && !one.join("sub").exists());
    assert_eq!(cut_paths(cx), None);
    // The source pane lists the move through the shared session.
    wait_until(cx, |cx| left.read_with(cx, |pane, _| pane.tree.count == 0));
}

#[cfg(unix)]
#[gpui::test]
async fn a_later_copy_wins_over_the_cut(cx: &mut TestAppContext) {
    let Some(server) = SftpServer::start() else {
        return;
    };
    let fixture = tempfile::tempdir().unwrap();
    let (one, two) = (fixture.path().join("one"), fixture.path().join("two"));
    fs::create_dir_all(&one).unwrap();
    fs::create_dir_all(&two).unwrap();
    fs::write(one.join("f.txt"), "f").unwrap();
    fs::write(two.join("t.txt"), "t").unwrap();
    let session = Source::Remote(server.session.clone());
    let Pair {
        left, right, cx, ..
    } = open_pair((session.clone(), &one), (session, &two), &server, cx);
    forward_moves(&right, cx);

    // Text copied anywhere else replaces the cut on the clipboard.
    select(&left, "f.txt", cx);
    cx.simulate_keystrokes("secondary-x");
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("hola".into()));
    paste(&right, cx);
    cx.run_until_parked();
    assert_eq!(cut_paths(cx), None);
    assert!(one.join("f.txt").exists() && !two.join("f.txt").exists());

    // Copy for the other pane (F4) after Cut copies instead of moving.
    select(&left, "f.txt", cx);
    cx.simulate_keystrokes("secondary-x");
    assert!(cut_paths(cx).is_some());
    cx.simulate_keystrokes("f4");
    assert_eq!(cut_paths(cx), None);
    paste(&right, cx);
    wait_until(cx, |_| two.join("f.txt").exists());
    assert_eq!(fs::read(one.join("f.txt")).unwrap(), b"f");
}

#[cfg(unix)]
#[gpui::test]
async fn disconnecting_forgets_a_remote_cut(cx: &mut TestAppContext) {
    let Some(server) = SftpServer::start() else {
        return;
    };
    let fixture = tempfile::tempdir().unwrap();
    let (local, remote) = (fixture.path().join("local"), fixture.path().join("remote"));
    fs::create_dir_all(&local).unwrap();
    fs::create_dir_all(&remote).unwrap();
    fs::write(local.join("a.txt"), "a").unwrap();
    fs::write(remote.join("r.txt"), "r").unwrap();
    let Pair {
        left, right, cx, ..
    } = open_pair(
        (Source::Local, &local),
        (Source::Remote(server.session.clone()), &remote),
        &server,
        cx,
    );
    // A local cut survives another session's disconnect.
    select(&left, "a.txt", cx);
    cx.simulate_keystrokes("secondary-x");
    cx.update(|_, cx| forget_session(&server.session, cx));
    assert!(cut_paths(cx).is_some());

    right.update_in(cx, |pane, _, cx| {
        pane.tree.select_all();
        pane.finder_cut(cx);
    });
    assert_eq!(cut_paths(cx), Some(vec![remote.join("r.txt")]));
    cx.update(|_, cx| forget_session(&server.session, cx));
    assert_eq!(cut_paths(cx), None);
}
