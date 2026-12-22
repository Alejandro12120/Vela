//! The file pane's right-click menu.

use std::path::{Path, PathBuf};

use rune::{Key, Tx, col};

use super::{pane::Pane, tree::Row};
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

fn actions(
    on_row: bool,
    selected: usize,
    run: RunState,
    terminal: TerminalHere,
    permissions: PermissionsItem,
    copy_icon: IconName,
    external: Option<&crate::external_terminal::Installed>,
) -> Vec<Item> {
    let mut actions = vec![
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
        Item::new(
            Action::Rename,
            IconName::Pencil,
            "Rename",
            "↵",
            on_row && selected == 1,
        ),
    ];
    if run != RunState::Hidden {
        actions.push(Item::new(
            Action::Run,
            IconName::Play,
            "Run",
            "",
            matches!(run, RunState::Enabled | RunState::Remote),
        ));
    }
    if run == RunState::Remote {
        actions.push(Item::new(
            Action::RunInExternalTerminal,
            IconName::ExternalLink,
            crate::external_terminal::action_label("Run", external),
            "",
            true,
        ));
    }
    if terminal == TerminalHere::Shown {
        actions.push(Item::new(
            Action::OpenTerminalHere,
            IconName::SquareTerminal,
            "Open Terminal Here",
            "",
            true,
        ));
    }
    if permissions != PermissionsItem::Hidden {
        actions.push(Item::new(
            Action::Permissions,
            IconName::Lock,
            "Permissions…",
            "",
            on_row && permissions == PermissionsItem::Enabled,
        ));
    }
    actions.extend([
        Item::new(
            Action::Delete,
            IconName::Trash,
            "Delete…",
            shortcut("⌘⌫", "Delete"),
            on_row && selected > 0,
        )
        .danger(),
        Item::new(
            Action::Copy,
            copy_icon,
            "Copy to Other Pane",
            "F5",
            on_row && selected > 0,
        ),
        Item::new(
            Action::Refresh,
            IconName::Refresh,
            "Refresh",
            shortcut("⌘R", "Ctrl+R"),
            true,
        ),
    ]);
    actions
}

pub fn item_key(pane: &str, index: usize) -> String {
    format!("{pane}/menu/{index}")
}

/// The menu for `pane`, 224 px wide, with Delete's danger tone and the items'
/// shortcuts.
pub fn view(
    pane: &Pane,
    menu: &Menu,
    external: Option<&crate::external_terminal::Installed>,
    t: &Theme,
) -> rune::El {
    let items = actions(
        menu.on_row,
        pane.tree.selected.len(),
        pane.run_state(),
        pane.terminal_here(),
        pane.permissions_item(),
        pane.copy_icon(),
        external,
    );
    let id = pane.id;
    let scope = format!("{}/menu", pane.key());
    let key = pane.key();
    let _ = separator;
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
            .children(items.into_iter().enumerate().map(|(index, item)| {
                let Item {
                    action,
                    icon,
                    label,
                    shortcut,
                    enabled,
                    danger,
                } = item;
                let row = menu_item(
                    item_key(key, index),
                    icon,
                    &label,
                    shortcut,
                    enabled,
                    danger,
                    t,
                );
                if enabled {
                    row.on_press(move |s: &mut App, tx: &mut Tx| {
                        s.ws.file_menu_action(id, action, tx)
                    })
                } else {
                    row
                }
            })),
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

    fn labels(terminal: TerminalHere, run: RunState) -> Vec<String> {
        actions(
            true,
            1,
            run,
            terminal,
            PermissionsItem::Hidden,
            IconName::Copy,
            None,
        )
        .into_iter()
        .map(|item| item.label.to_string())
        .collect()
    }

    fn permissions_item(on_row: bool, item: PermissionsItem) -> Option<(usize, bool)> {
        actions(
            on_row,
            1,
            RunState::Hidden,
            TerminalHere::Shown,
            item,
            IconName::Copy,
            None,
        )
        .iter()
        .position(|item| matches!(item.action, Action::Permissions))
        .map(|index| (index, actions_enabled(on_row, item, index)))
    }

    fn actions_enabled(on_row: bool, item: PermissionsItem, index: usize) -> bool {
        actions(
            on_row,
            1,
            RunState::Hidden,
            TerminalHere::Shown,
            item,
            IconName::Copy,
            None,
        )[index]
            .enabled
    }

    #[test]
    fn permissions_sit_before_delete_and_need_a_changeable_row() {
        let labels: Vec<_> = actions(
            true,
            1,
            RunState::Hidden,
            TerminalHere::Shown,
            PermissionsItem::Enabled,
            IconName::Copy,
            None,
        )
        .into_iter()
        .map(|item| item.label.to_string())
        .collect();
        let at = labels
            .iter()
            .position(|label| label == "Permissions…")
            .unwrap();
        assert_eq!(labels[at - 1], "Open Terminal Here");
        assert_eq!(labels[at + 1], "Delete…");
        assert!(matches!(
            permissions_item(true, PermissionsItem::Enabled),
            Some((_, true))
        ));
        assert!(matches!(
            permissions_item(true, PermissionsItem::Disabled),
            Some((_, false))
        ));
        assert!(matches!(
            permissions_item(false, PermissionsItem::Enabled),
            Some((_, false))
        ));
        assert_eq!(permissions_item(true, PermissionsItem::Hidden), None);
    }

    #[test]
    fn open_terminal_here_is_offered_only_where_terminals_exist() {
        assert!(
            !labels(TerminalHere::Hidden, RunState::Enabled).contains(&"Open Terminal Here".into())
        );
        let shown = labels(TerminalHere::Shown, RunState::Remote);
        let here = shown
            .iter()
            .position(|label| label == "Open Terminal Here")
            .unwrap();
        assert_eq!(shown[here - 2], "Run");
        assert_eq!(shown[here + 1], "Delete…");
        let folder = labels(TerminalHere::Shown, RunState::Hidden);
        let here = folder
            .iter()
            .position(|label| label == "Open Terminal Here")
            .unwrap();
        assert_eq!(folder[here - 1], "Rename");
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
