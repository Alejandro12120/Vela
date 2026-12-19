use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, Context, FocusHandle, MouseButton, Pixels, Point, Role, Window, anchored, deferred,
    div, point, prelude::*, px,
};

use crate::{
    components::{menu::menu_item, modal, motion},
    icons::IconName,
    pane::Pane,
    theme::Theme,
    tree::Row,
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
    label: gpui::SharedString,
    shortcut: &'static str,
    enabled: bool,
    danger: bool,
}

impl Item {
    fn new(
        action: Action,
        icon: IconName,
        label: impl Into<gpui::SharedString>,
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

pub struct Menu {
    pub position: Point<Pixels>,
    pub folder: PathBuf,
    /// Where "Open Terminal Here" starts, from the right-clicked row.
    pub terminal_directory: PathBuf,
    pub on_row: bool,
    /// Scroll travel over the file list since the menu opened. A physical
    /// two-finger click on a macOS trackpad jitters by a few pixels.
    pub scrolled: Pixels,
    pub scope: FocusHandle,
    pub first: FocusHandle,
    pub last: FocusHandle,
}

/// Whether "Permissions…" is offered: remote panes only, disabled when the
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
            crate::keybindings::shortcut("⌘⇧N", "Ctrl+⇧N"),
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
            crate::keybindings::shortcut("⌘⌫", "Delete"),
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
            crate::keybindings::shortcut("⌘R", "Ctrl+R"),
            true,
        ),
    ]);
    actions
}

impl Menu {
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &self,
        selected: usize,
        run: RunState,
        terminal: TerminalHere,
        permissions: PermissionsItem,
        copy_icon: IconName,
        theme: Theme,
        cx: &Context<Pane>,
    ) -> AnyElement {
        let actions = actions(
            self.on_row,
            selected,
            run,
            terminal,
            permissions,
            copy_icon,
            crate::external_terminal::ExternalTerminals::selected(cx),
        );
        let last = actions.len() - 1;
        let panel = div()
            .id("file-menu")
            .role(Role::Menu)
            .track_focus(&self.scope)
            .key_context("FileMenu")
            .tab_group()
            .tab_stop(false)
            .on_action({
                let scope = self.scope.clone();
                let first = self.first.clone();
                cx.listener(move |_, _: &modal::Next, window, cx| {
                    window.focus_next(cx);
                    if !scope.contains_focused(window, cx) {
                        first.focus(window, cx);
                    }
                })
            })
            .on_action({
                let scope = self.scope.clone();
                let last = self.last.clone();
                cx.listener(move |_, _: &modal::Previous, window, cx| {
                    window.focus_prev(cx);
                    if !scope.contains_focused(window, cx) {
                        last.focus(window, cx);
                    }
                })
            })
            .occlude()
            .w(px(224.))
            .p_1()
            .rounded(px(8.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.raised)
            .shadow(vec![gpui::BoxShadow {
                color: theme.overlay,
                offset: point(px(0.), px(4.)),
                blur_radius: px(16.),
                inset: false,
                spread_radius: px(0.),
            }])
            .on_mouse_down_out(cx.listener(|pane, _, _, cx| pane.dismiss_menu(cx)))
            .children(actions.into_iter().enumerate().map(|(index, item)| {
                let Item {
                    action,
                    icon,
                    label,
                    shortcut,
                    enabled,
                    danger,
                } = item;
                menu_item(icon, label, shortcut, enabled, danger, theme)
                    .id(("file-menu-action", index))
                    .role(Role::MenuItem)
                    .tab_index(0)
                    .tab_stop(enabled)
                    .when(index == 0, |row| row.track_focus(&self.first))
                    .when(index == last, |row| row.track_focus(&self.last))
                    .when(enabled, |row| {
                        row.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |pane, _, window, cx| {
                                cx.stop_propagation();
                                pane.menu_action(action, window, cx)
                            }))
                    })
            }));
        deferred(
            anchored()
                .position(self.position)
                .snap_to_window_with_margin(px(8.))
                .child(motion::appear(panel, "file-menu-appear", 3., motion::FAST)),
        )
        .with_priority(1)
        .into_any_element()
    }
}

pub struct Tooltip(pub gpui::SharedString);

pub fn tooltip(
    text: impl Into<gpui::SharedString>,
) -> impl Fn(&mut Window, &mut gpui::App) -> gpui::AnyView {
    let text = text.into();
    move |_, cx| cx.new(|_| Tooltip(text.clone())).into()
}

impl Tooltip {
    pub fn wrapped(text: gpui::SharedString) -> impl gpui::Render {
        WrappedTooltip(text)
    }
}

impl gpui::Render for Tooltip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let theme = Theme::current(window, cx);
        let (title, details) = self.0.split_once('\n').unwrap_or((&self.0, ""));
        let title = title.to_owned();
        tooltip_surface(theme)
            .child(
                gpui::div()
                    .debug_selector({
                        let title = title.clone();
                        move || format!("tooltip-title-{title}")
                    })
                    .child(title),
            )
            .when(!details.is_empty(), |tooltip| {
                tooltip.child(
                    div()
                        .debug_selector(|| "tooltip-details".into())
                        .mt_1()
                        .max_w(px(280.))
                        .text_color(theme.secondary_text)
                        .children(details.lines().map(|line| div().child(line.to_owned()))),
                )
            })
    }
}

struct WrappedTooltip(gpui::SharedString);

impl gpui::Render for WrappedTooltip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let viewport = window.viewport_size();
        tooltip_surface(Theme::current(window, cx))
            .id("wrapped-tooltip")
            .role(Role::Tooltip)
            .max_w((viewport.width - px(16.)).min(px(480.)))
            .max_h(viewport.height * 0.5)
            .overflow_y_scroll()
            .font_family(crate::theme::monospace())
            .whitespace_normal()
            .children(self.0.lines().enumerate().map(|(index, line)| {
                div()
                    .when(index > 0, |line| line.mt_1())
                    .child(line.to_owned())
            }))
    }
}

pub(crate) fn tooltip_surface(theme: Theme) -> gpui::Div {
    div()
        .debug_selector(|| "tooltip".into())
        .px_2()
        .py_1()
        .rounded(px(6.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.raised)
        .text_color(theme.text)
        .text_size(px(12.))
}

#[cfg(test)]
mod tests {
    use std::{path::Path, sync::Arc};

    use vela_core::{Entry, EntryKind};

    use super::*;
    use crate::tree::{RowState, prepare};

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
