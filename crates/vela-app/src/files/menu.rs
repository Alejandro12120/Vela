//! The file pane's right-click menu.

use std::path::{Path, PathBuf};

use rune::{Key, Tx, col};

use super::{
    pane::Pane,
    tree::{Navigation, Row},
};
use crate::{
    App,
    components::{
        menu::{menu_item, separator},
        motion,
    },
    icons::IconName,
    keys::shortcut,
    theme::Theme,
};

#[derive(Clone, Copy)]
pub enum Action {
    NewFolder,
    NewFile,
    Rename,
    Run,
    RunInExternalTerminal,
    OpenTerminalHere,
    Permissions,
    Delete,
    Copy,
    Share,
    Forward,
    ToggleHidden,
    Refresh,
}

/// Whether "Run" is offered for the selection.
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum RunState {
    Hidden,
    Disabled,
    Enabled,
    Remote,
}

struct Item {
    action: Action,
    icon: IconName,
    label: String,
    shortcut: &'static str,
    enabled: bool,
    danger: bool,
}

impl Item {
    fn new(
        action: Action,
        icon: IconName,
        label: impl Into<String>,
        shortcut: &'static str,
        enabled: bool,
    ) -> Self {
        Self {
            action,
            icon,
            label: label.into(),
            shortcut,
            enabled,
            danger: false,
        }
    }

    fn danger(mut self) -> Self {
        self.danger = true;
        self
    }
}

/// The folder "Open Terminal Here" starts in: a folder row (or a folder's
/// loading or error placeholder) itself, a file's parent, else the pane root.
pub fn terminal_directory(root: &Path, row: Option<&Row>) -> PathBuf {
    let Some(row) = row else {
        return root.to_path_buf();
    };
    if row.entry().is_none_or(|entry| entry.is_directory()) {
        return row.path().to_path_buf();
    }
    row.path()
        .parent()
        .map_or_else(|| root.to_path_buf(), Path::to_path_buf)
}

/// The open menu, at a point in window coordinates.
pub struct Menu {
    pub x: f32,
    pub y: f32,
    pub folder: PathBuf,
    /// Where "Open Terminal Here" starts, from the right-clicked row.
    pub terminal_directory: PathBuf,
    pub on_row: bool,
    /// Scroll travel over the file list since the menu opened. A physical
    /// two-finger click on a macOS trackpad jitters by a few pixels.
    pub scrolled: f32,
}

/// selection holds nothing but symbolic links, which are never changed.
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum PermissionsItem {
    Hidden,
    Disabled,
    Enabled,
}

/// Whether the pane can open an integrated terminal: remote panes only, since
/// terminal tabs are SSH sessions.
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum TerminalHere {
    Hidden,
    Shown,
}

/// What the menu needs to know of the pane beside its selection.
struct Around<'a> {
    copy_icon: IconName,
    /// Where a copy goes, by name. None while nothing can be copied there.
    destination: Option<&'a str>,
    /// There is no other pane: the server isn't connected.
    alone: bool,
    /// The system has a share menu.
    share: bool,
    hidden_shown: bool,
    /// Whether there is somewhere to go forward to, in a pane too narrow for
    /// that button.
    forward: Option<bool>,
}

/// The menu's groups, split by a line: what the folder takes, what is done to
/// the selection, running, the listing, and Delete alone at the end.
fn groups(
    on_row: bool,
    selected: usize,
    run: RunState,
    terminal: TerminalHere,
    permissions: PermissionsItem,
    around: Around,
    external: Option<&crate::external_terminal::Installed>,
) -> Vec<Vec<Item>> {
    let create = vec![
        Item::new(
            Action::NewFolder,
            IconName::FolderPlus,
            "New Folder",
            shortcut("⌘⇧N", "Ctrl+⇧N"),
            true,
        ),
        Item::new(
            Action::NewFile,
            IconName::FilePlus,
            "New Text File",
            "",
            true,
        ),
    ];
    let mut selection = vec![Item::new(
        Action::Rename,
        IconName::Pencil,
        "Rename",
        "↵",
        on_row && selected == 1,
    )];
    if permissions != PermissionsItem::Hidden {
        selection.push(Item::new(
            Action::Permissions,
            IconName::Lock,
            "Permissions…",
            "",
            on_row && permissions == PermissionsItem::Enabled,
        ));
    }
    if !around.alone {
        selection.push(Item::new(
            Action::Copy,
            around.copy_icon,
            around.destination.map_or_else(
                || "Copy to Other Pane".to_owned(),
                |name| format!("Copy to {name}"),
            ),
            "F5",
            on_row && selected > 0 && around.destination.is_some(),
        ));
    }
    if around.share {
        selection.push(Item::new(
            Action::Share,
            IconName::Share,
            "Share…",
            "",
            on_row && selected > 0,
        ));
    }
    let mut start = Vec::new();
    if run != RunState::Hidden {
        start.push(Item::new(
            Action::Run,
            IconName::Play,
            "Run",
            "",
            matches!(run, RunState::Enabled | RunState::Remote),
        ));
    }
    if run == RunState::Remote {
        start.push(Item::new(
            Action::RunInExternalTerminal,
            IconName::ExternalLink,
            crate::external_terminal::action_label("Run", external),
            "",
            true,
        ));
    }
    if terminal == TerminalHere::Shown {
        start.push(Item::new(
            Action::OpenTerminalHere,
            IconName::SquareTerminal,
            "Open Terminal Here",
            "",
            true,
        ));
    }
    let mut listing = Vec::from_iter(around.forward.map(|enabled| {
        Item::new(
            Action::Forward,
            IconName::Forward,
            "Forward",
            shortcut("⌘]", "Ctrl+]"),
            enabled,
        )
    }));
    let (icon, label) = if around.hidden_shown {
        (IconName::EyeOff, "Hide Hidden Files")
    } else {
        (IconName::Eye, "Show Hidden Files")
    };
    listing.push(Item::new(
        Action::ToggleHidden,
        icon,
        label,
        shortcut("⌘⇧.", "Ctrl+⇧."),
        true,
    ));
    listing.push(Item::new(
        Action::Refresh,
        IconName::Refresh,
        "Refresh",
        shortcut("⌘R", "Ctrl+R"),
        true,
    ));
    let delete = vec![
        Item::new(
            Action::Delete,
            IconName::Trash,
            "Delete…",
            shortcut("⌘⌫", "Delete"),
            on_row && selected > 0,
        )
        .danger(),
    ];
    let mut groups = vec![create, selection, start, listing, delete];
    groups.retain(|group| !group.is_empty());
    groups
}

pub fn item_key(pane: &str, index: usize) -> String {
    format!("{pane}/menu/{index}")
}

/// The menu for `pane`, 224 px wide, with Delete's danger tone and the items'
/// shortcuts.
pub fn view(
    pane: &Pane,
    menu: &Menu,
    destination: Option<&str>,
    external: Option<&crate::external_terminal::Installed>,
    t: &Theme,
) -> rune::El {
    let groups = groups(
        menu.on_row,
        pane.tree.selected.len(),
        pane.run_state(),
        pane.terminal_here(),
        pane.permissions_item(),
        Around {
            copy_icon: pane.copy_icon(),
            destination,
            alone: pane.alone,
            share: super::share::OFFERED,
            hidden_shown: pane.tree.show_hidden,
            forward: (pane.width < super::view::WIDE)
                .then(|| pane.target(Navigation::Forward).is_some()),
        },
        external,
    );
    let id = pane.id;
    let scope = format!("{}/menu", pane.key());
    let key = pane.key();
    let mut rows = Vec::new();
    let mut index = 0;
    for group in groups {
        if !rows.is_empty() {
            rows.push(separator(t).mx(4.).key(format!("{key}/menu/line/{index}")));
        }
        for item in group {
            let row = menu_item(
                item_key(key, index),
                item.icon,
                &item.label,
                item.shortcut,
                item.enabled,
                item.danger,
                t,
            );
            let action = item.action;
            rows.push(if item.enabled {
                row.on_press(move |s: &mut App, tx: &mut Tx| s.ws.file_menu_action(id, action, tx))
            } else {
                row
            });
            index += 1;
        }
    }
    motion::pop(
        col()
            .key(scope.clone())
            .role("menu")
            .label("Files")
            .anchored_rect(
                [menu.x, menu.y, 0., 0.],
                rune::Side::Bottom,
                rune::Align::Start,
                0.,
            )
            .w(224.)
            .padding(4.)
            .radius(8.)
            .border(1., t.border)
            .fill(t.raised)
            .shadow(4., 16., t.overlay)
            .modal_tx(true, move |s: &mut App, tx: &mut Tx| {
                s.ws.dismiss_file_menu(id, tx)
            })
            // Scrolling the list under the menu closes it and still scrolls.
            .modal_wheel_outside(true)
            .on_key(move |s: &mut App, event, tx: &mut Tx| match event.key {
                Key::Down => {
                    tx.focus_next_in(scope.clone(), true);
                    true
                }
                Key::Up => {
                    tx.focus_previous_in(scope.clone(), true);
                    true
                }
                Key::Tab => {
                    if event.mods.shift {
                        tx.focus_previous_in(scope.clone(), true);
                    } else {
                        tx.focus_next_in(scope.clone(), true);
                    }
                    true
                }
                _ => super::view::menu_key(s, id, event, tx),
            })
            .children(rows),
        // From below, so that no item is under the pointer that opened it.
        4.,
        t.still,
    )
}

#[cfg(test)]
mod tests {
    use std::{path::Path, sync::Arc};

    use vela_core::{Entry, EntryKind};

    use super::super::tree::{RowState, prepare};
    use super::*;

    /// The groups for one selected row, as labels; a disabled one in brackets.
    fn shown(
        share: bool,
        on_row: bool,
        selected: usize,
        run: RunState,
        terminal: TerminalHere,
        permissions: PermissionsItem,
    ) -> Vec<Vec<String>> {
        let label = |item: Item| match item.enabled {
            true => item.label,
            false => format!("[{}]", item.label),
        };
        groups(
            on_row,
            selected,
            run,
            terminal,
            permissions,
            Around {
                copy_icon: IconName::Copy,
                destination: Some("web-2"),
                alone: false,
                share,
                hidden_shown: false,
                forward: None,
            },
            None,
        )
        .into_iter()
        .map(|group| group.into_iter().map(label).collect())
        .collect()
    }

    #[test]
    fn the_menu_groups_its_items_and_ends_with_delete() {
        use PermissionsItem as P;
        use TerminalHere as T;
        let create = &["New Folder", "New Text File"][..];
        let refresh = &["Show Hidden Files", "Refresh"][..];
        let delete = &["Delete…"][..];
        let external = crate::external_terminal::action_label("Run", None);
        assert_eq!(
            shown(false, true, 1, RunState::Remote, T::Shown, P::Enabled),
            [
                create,
                &["Rename", "Permissions…", "Copy to web-2"],
                &["Run", &external, "Open Terminal Here"],
                refresh,
                delete,
            ]
        );
        // Several items, among them only links.
        assert_eq!(
            shown(false, true, 3, RunState::Hidden, T::Shown, P::Disabled),
            [
                create,
                &["[Rename]", "[Permissions…]", "Copy to web-2"],
                &["Open Terminal Here"],
                refresh,
                delete,
            ]
        );
        // A local pane has neither terminals nor permissions.
        assert_eq!(
            shown(false, true, 1, RunState::Disabled, T::Hidden, P::Hidden),
            [
                create,
                &["Rename", "Copy to web-2"],
                &["[Run]"],
                refresh,
                delete,
            ]
        );
        assert_eq!(
            shown(false, false, 1, RunState::Hidden, T::Hidden, P::Hidden),
            [
                create,
                &["[Rename]", "[Copy to web-2]"],
                refresh,
                &["[Delete…]"],
            ]
        );
    }

    #[test]
    fn share_ends_the_selection_group_where_the_system_offers_it() {
        use PermissionsItem as P;
        use TerminalHere as T;
        let selection = |share, on_row, selected, terminal, permissions| -> Vec<String> {
            shown(
                share,
                on_row,
                selected,
                RunState::Hidden,
                terminal,
                permissions,
            )
            .swap_remove(1)
        };
        // A remote pane, then a local one.
        assert_eq!(
            selection(true, true, 1, T::Shown, P::Enabled),
            ["Rename", "Permissions…", "Copy to web-2", "Share…"]
        );
        assert_eq!(
            selection(true, true, 3, T::Hidden, P::Hidden),
            ["[Rename]", "Copy to web-2", "Share…"]
        );
        // Off the rows, or with nothing selected.
        for (on_row, selected) in [(false, 1), (true, 0)] {
            assert_eq!(
                selection(true, on_row, selected, T::Hidden, P::Hidden),
                ["[Rename]", "[Copy to web-2]", "[Share…]"]
            );
        }
        assert_eq!(
            selection(false, true, 1, T::Hidden, P::Hidden),
            ["Rename", "Copy to web-2"]
        );
    }

    fn row(path: &str, kind: Option<EntryKind>) -> Row {
        let path = Path::new(path);
        let state = match kind {
            Some(kind) => {
                let entry = Entry {
                    name: path.file_name().unwrap().into(),
                    kind,
                    symlink_target_kind: None,
                    size: None,
                    mtime: None,
                    mode: None,
                    uid: None,
                    gid: None,
                    owner_name: None,
                    group_name: None,
                };
                RowState::Entry(prepare(path.parent().unwrap(), vec![entry]).remove(0))
            }
            None => RowState::Loading(Arc::from(path)),
        };
        Row {
            depth: 1,
            expanded: false,
            context: false,
            state,
        }
    }

    #[test]
    fn the_terminal_starts_in_the_folder_row_or_the_files_parent() {
        let root = Path::new("/srv");
        assert_eq!(terminal_directory(root, None), root);
        let folder = row("/srv/app/logs", Some(EntryKind::Directory));
        assert_eq!(
            terminal_directory(root, Some(&folder)),
            Path::new("/srv/app/logs")
        );
        let file = row("/srv/app/logs/today.log", Some(EntryKind::File));
        assert_eq!(
            terminal_directory(root, Some(&file)),
            Path::new("/srv/app/logs")
        );
        let loading = row("/srv/app/cache", None);
        assert_eq!(
            terminal_directory(root, Some(&loading)),
            Path::new("/srv/app/cache")
        );
    }
}
