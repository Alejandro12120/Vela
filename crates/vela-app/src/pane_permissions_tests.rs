//! "Permissions…" in remote panes, applied through an SFTP session.
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
};

use gpui::{Entity, TestAppContext, VisualTestContext};
use vela_core::permissions::Scope;

use super::*;
use crate::{
    context_menu::PermissionsItem,
    pane::finder::cut_tests::{Pair, SftpServer, open_pair, select, wait_until},
    permissions_dialog::PermissionsDialog,
    tree::Selection,
};

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
}

fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn select_names(pane: &Entity<Pane>, names: &[&str], cx: &mut VisualTestContext) {
    pane.update(cx, |pane, cx| {
        let indices: Vec<_> = names
            .iter()
            .map(|name| {
                pane.tree
                    .rows
                    .iter()
                    .position(|row| row.path().file_name() == Some(name.as_ref()))
                    .unwrap_or_else(|| panic!("no row {name}"))
            })
            .collect();
        pane.tree.select(indices[0], Selection::Single);
        for index in &indices[1..] {
            pane.tree.select(*index, Selection::Toggle);
        }
        cx.notify();
    });
}

fn item(pane: &Entity<Pane>, cx: &mut VisualTestContext) -> PermissionsItem {
    pane.read_with(cx, |pane, _| pane.permissions_item())
}

fn open(pane: &Entity<Pane>, cx: &mut VisualTestContext) -> Entity<PermissionsDialog> {
    pane.update_in(cx, |pane, window, cx| pane.open_permissions(window, cx))
        .expect("the dialog opens")
}

fn apply(
    dialog: &Entity<PermissionsDialog>,
    cx: &mut VisualTestContext,
    edit: impl FnOnce(&mut PermissionsDialog, &mut Window, &mut Context<PermissionsDialog>),
) {
    dialog.update_in(cx, |dialog, window, cx| {
        edit(dialog, window, cx);
        dialog.apply(window, cx);
    });
}

#[gpui::test]
async fn the_menu_item_is_remote_only_and_skips_symlink_selections(cx: &mut TestAppContext) {
    let Some(server) = SftpServer::start() else {
        return;
    };
    let fixture = tempfile::tempdir().unwrap();
    let (local, remote) = (fixture.path().join("local"), fixture.path().join("remote"));
    fs::create_dir_all(&local).unwrap();
    fs::create_dir_all(&remote).unwrap();
    fs::write(local.join("l.txt"), "l").unwrap();
    fs::write(remote.join("r.txt"), "r").unwrap();
    symlink(remote.join("r.txt"), remote.join("s-link")).unwrap();
    let Pair {
        left, right, cx, ..
    } = open_pair(
        (Source::Local, &local),
        (Source::Remote(server.session.clone()), &remote),
        &server,
        cx,
    );
    select(&left, "l.txt", cx);
    assert!(item(&left, cx) == PermissionsItem::Hidden);
    select(&right, "r.txt", cx);
    assert!(item(&right, cx) == PermissionsItem::Enabled);
    select(&right, "s-link", cx);
    assert!(item(&right, cx) == PermissionsItem::Disabled);
    assert!(
        right
            .update_in(cx, |pane, window, cx| pane.open_permissions(window, cx))
            .is_none()
    );
    select_names(&right, &["r.txt", "s-link"], cx);
    assert!(item(&right, cx) == PermissionsItem::Enabled);
}

#[gpui::test]
async fn applies_changed_bits_per_item_and_recursively(cx: &mut TestAppContext) {
    let Some(server) = SftpServer::start() else {
        return;
    };
    let fixture = tempfile::tempdir().unwrap();
    let (local, remote) = (fixture.path().join("local"), fixture.path().join("remote"));
    let outside = fixture.path().join("outside.txt");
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
    let Pair {
        right,
        transfers,
        cx,
        ..
    } = open_pair(
        (Source::Local, &local),
        (Source::Remote(server.session.clone()), &remote),
        &server,
        cx,
    );

    // Mixed execute bits stay per item; only group write changes.
    select_names(&right, &["a.txt", "b.sh", "link"], cx);
    let dialog = open(&right, cx);
    dialog.read_with(cx, |dialog, _| {
        assert!(dialog.draft().has_mixed());
        assert_eq!(dialog.draft().symbolic(), "rw?r-?r-?");
    });
    apply(&dialog, cx, |dialog, window, cx| {
        dialog.toggle(0o020, window, cx)
    });
    wait_until(cx, |cx| {
        transfers.read_with(cx, |queue, _| queue.permissions().is_none())
    });
    assert_eq!(mode(&remote.join("a.txt")), 0o664);
    assert_eq!(mode(&remote.join("b.sh")), 0o775);
    assert_eq!(mode(&outside), 0o646, "the link target is unchanged");
    assert_eq!(
        transfers
            .read_with(cx, |queue, _| queue.notice().map(str::to_owned))
            .as_deref(),
        Some("Skipped 1 symbolic link")
    );
    // The listing refreshes, so the Permissions column shows the new mode.
    wait_until(cx, |cx| {
        right.read_with(cx, |pane, _| {
            pane.tree.rows.iter().any(|row| {
                row.entry().is_some_and(|entry| {
                    entry.name == "a.txt" && entry.mode.map(|mode| mode & 0o7777) == Some(0o664)
                })
            })
        })
    });

    // Clearing others write recursively keeps execute on folders.
    select(&right, "dir", cx);
    let dialog = open(&right, cx);
    apply(&dialog, cx, |dialog, window, cx| {
        dialog.set_scope(Scope::Everything, cx);
        dialog.toggle(0o002, window, cx);
    });
    wait_until(cx, |cx| {
        transfers.read_with(cx, |queue, _| queue.permissions().is_none())
    });
    assert_eq!(mode(&remote.join("dir")), 0o755);
    assert_eq!(mode(&remote.join("dir/inner")), 0o755);
    assert_eq!(mode(&remote.join("dir/inner/c.txt")), 0o644);
}

#[gpui::test]
async fn the_octal_field_validates_and_makes_every_bit_explicit(cx: &mut TestAppContext) {
    let Some(server) = SftpServer::start() else {
        return;
    };
    let fixture = tempfile::tempdir().unwrap();
    let (local, remote) = (fixture.path().join("local"), fixture.path().join("remote"));
    fs::create_dir_all(&local).unwrap();
    fs::create_dir_all(&remote).unwrap();
    fs::write(local.join("l.txt"), "l").unwrap();
    for (name, value) in [("a.txt", 0o644), ("b.sh", 0o4755)] {
        fs::write(remote.join(name), name).unwrap();
        set_mode(&remote.join(name), value);
    }
    let Pair {
        right,
        transfers,
        cx,
        ..
    } = open_pair(
        (Source::Local, &local),
        (Source::Remote(server.session.clone()), &remote),
        &server,
        cx,
    );
    select(&right, "a.txt", cx);
    let dialog = open(&right, cx);
    let octal = dialog.read_with(cx, |dialog, cx| {
        assert_eq!(dialog.octal_input().read(cx).value(), "644");
        assert!(!dialog.can_apply(), "nothing changed yet");
        dialog.octal_input()
    });
    let type_octal = |text: &str, cx: &mut VisualTestContext| {
        octal.update_in(cx, |input, window, cx| input.set_value(text, window, cx));
        cx.run_until_parked();
    };
    type_octal("75a", cx);
    dialog.read_with(cx, |dialog, _| assert!(!dialog.can_apply()));
    type_octal("0640", cx);
    dialog.read_with(cx, |dialog, _| {
        assert!(dialog.can_apply());
        assert_eq!(dialog.draft().mode(), Some(0o640));
        assert_eq!(dialog.draft().symbolic(), "rw-r-----");
    });
    dialog.update_in(cx, |dialog, window, cx| dialog.apply(window, cx));
    wait_until(cx, |cx| {
        transfers.read_with(cx, |queue, _| queue.permissions().is_none())
    });
    assert_eq!(mode(&remote.join("a.txt")), 0o640);

    // A mixed selection shows an empty field and opens Advanced for setuid.
    select_names(&right, &["a.txt", "b.sh"], cx);
    let dialog = open(&right, cx);
    dialog.read_with(cx, |dialog, cx| {
        assert_eq!(dialog.octal_input().read(cx).value(), "");
        assert!(dialog.advanced());
        assert!(!dialog.can_apply());
    });
    dialog.update_in(cx, |dialog, window, cx| dialog.cancel(window, cx));
    cx.run_until_parked();
    assert!(transfers.read_with(cx, |queue, _| queue.permissions().is_none()));
    assert_eq!(mode(&remote.join("b.sh")), 0o4755);
}
