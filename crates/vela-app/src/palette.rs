//! Go to (Ctrl+K, Cmd+K on macOS): one field that finds servers, files in the
//! folders already listed and actions. It never reads a disk or a server, and
//! an action runs through the same function as its button.

use std::path::{Path, PathBuf};

use rune::{
    Color, El, Icon, Key, ScrollPos, ScrollSpec, TextEdit, TextHighlight, Transition, Tx, col, el,
    icon, row, text, text_input,
};
use vela_core::{EntryKind, path::abbreviate_path};

use crate::{
    App,
    components::{
        modal, motion, session_switch::SessionView, status_dot::status_dot, text_input::Edits as _,
    },
    external_terminal,
    files::{Pane, filter::Filter, tree::Child},
    icons::{IconName, sized},
    keys::shortcut,
    server_icons,
    server_search::ServerQuery,
    theme::{Theme, type_},
    workspace::{Connection, UpdateState, Workspace},
};

pub const KEY: &str = "palette";
pub const FIELD: &str = "palette/field";
const LIST: &str = "palette/list";

const WIDTH: f32 = 560.;
const MAX_HEIGHT: f32 = 520.;
const TOP: f32 = 6.;
const ROW_H: f32 = 30.;

/// Servers shown before anything is typed, and as results.
const SERVERS: (usize, usize) = (7, 6);
/// Files shown of each pane.
const FILES: usize = 5;
/// Files of each pane that one key press looks at.
const SCANNED: usize = 20_000;

/// The Go to field and what it found, which only changes with the text and
/// with the connections.
pub struct Palette {
    pub search: TextEdit,
    pub results: Vec<Found>,
    pub chosen: usize,
    /// No listed file matches, and there are folders that aren't listed.
    pub no_files: bool,
    /// The list's scroll offset, overflow and viewport height.
    scroll: [f32; 3],
}

#[derive(Clone, Debug, PartialEq)]
pub enum Go {
    Server(String),
    /// An item of the selected server's pane with this id.
    File(u64, PathBuf),
    Action(Action),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    NewTerminal,
    ShowFiles,
    ShowTerminal,
    OpenExternal,
    Disconnect,
    CancelConnect,
    AddServer,
    EditServer,
    McpAccess,
    Activity,
    Sidebar,
    CheckForUpdates,
    Update,
    Settings,
}

pub struct Found {
    pub go: Go,
    group: String,
    icon: &'static Icon,
    pub label: String,
    detail: String,
    /// What choosing it does, or its shortcut.
    pub hint: &'static str,
    connected: bool,
}

impl Found {
    pub fn key(&self) -> String {
        match &self.go {
            Go::Server(id) => format!("palette/server/{id}"),
            Go::File(pane, path) => format!("palette/file/{pane}/{}", path.display()),
            Go::Action(action) => format!("palette/action/{action:?}"),
        }
    }
}

impl Workspace {
    pub fn toggle_palette(&mut self, tx: &mut Tx) {
        if self.palette.is_some() {
            self.close_palette(tx);
        } else {
            self.open_palette(tx);
        }
    }

    /// Opens Go to, unless something else is waiting for an answer.
    pub fn open_palette(&mut self, tx: &mut Tx) {
        if self.palette.is_some() || self.palette_blocked() {
            return;
        }
        self.row_menu = None;
        self.security_hover = false;
        self.dismiss_mcp_activity();
        self.palette = Some(Palette {
            search: TextEdit::default(),
            results: Vec::new(),
            chosen: 0,
            no_files: false,
            scroll: [0.; 3],
        });
        self.search_palette();
        tx.focus_when_shown(FIELD, false);
    }

    /// A dialog, Settings, a pane's menu, a drag or an approval on screen.
    fn palette_blocked(&self) -> bool {
        let files = self.selected.as_ref().and_then(|id| {
            let connection = self.connections.get(id);
            match connection {
                Some(Connection::Connected { files, .. }) => Some(files),
                _ => None,
            }
        });
        self.quitting
            || self.loading
            || self.dialog.is_some()
            || self.mcp.is_open()
            || !self.mcp_live.broker.state().pending().is_empty()
            || self.settings_page.open
            || self.reorder.is_some()
            || self.left_menu.is_some()
            || self.shown_question().is_some()
            || files.is_some_and(|files| {
                files.transfers.has_dialog()
                    || files
                        .panes()
                        .any(|pane| pane.menu.is_some() || pane.source_menu)
            })
    }

    /// `VELA_DEV_PALETTE`.
    pub fn dev_open_palette(&mut self, tx: &mut Tx) {
        let Some(text) = crate::dev::palette() else {
            return;
        };
        self.open_palette(tx);
        if let Some(palette) = &mut self.palette {
            palette.search.replace_text(&text);
            self.search_palette();
        }
    }

    /// Closes it. Rune gives the focus back to what had it, and a prompt that
    /// came meanwhile shows.
    pub fn close_palette(&mut self, tx: &mut Tx) {
        if self.palette.take().is_some() {
            self.show_next_prompt(tx);
        }
    }

    /// Finds again what the text asks for, from the top.
    fn search_palette(&mut self) {
        let Some(palette) = &self.palette else {
            return;
        };
        let (results, no_files) = self.find_in_palette(&palette.search.text);
        if let Some(palette) = &mut self.palette {
            palette.results = results;
            palette.no_files = no_files;
            palette.chosen = 0;
        }
    }

    /// Follows a server that connected, closed or changed, keeping the choice.
    pub fn refresh_palette(&mut self) {
        let Some(palette) = &self.palette else {
            return;
        };
        let chosen = palette.results.get(palette.chosen).map(|f| f.go.clone());
        self.search_palette();
        if let Some(palette) = &mut self.palette
            && let Some(index) = palette
                .results
                .iter()
                .position(|found| Some(&found.go) == chosen.as_ref())
        {
            palette.chosen = index;
        }
    }

    fn move_in_palette(&mut self, down: bool, tx: &mut Tx) {
        let Some(palette) = &mut self.palette else {
            return;
        };
        let last = palette.results.len().saturating_sub(1);
        palette.chosen = if down {
            (palette.chosen + 1).min(last)
        } else {
            palette.chosen.saturating_sub(1)
        };
        if palette.chosen == 0 {
            // The heading too.
            tx.scroll_to_instant(LIST, 0., 0.);
        } else if let Some(found) = palette.results.get(palette.chosen) {
            tx.scroll_into_view_in(LIST, found.key());
        }
    }

    /// Closes the palette and goes to a result.
    fn run_palette(&mut self, index: usize, tx: &mut Tx) {
        let Some(palette) = &mut self.palette else {
            return;
        };
        if index >= palette.results.len() {
            return;
        }
        let go = palette.results.swap_remove(index).go;
        self.palette = None;
        // What follows takes the focus of a rename that was open.
        self.commit_renames(tx);
        match go {
            Go::Server(id) => self.go_to_server(&id, tx),
            Go::File(pane, path) => {
                self.switch_session_view(SessionView::Files, tx);
                if let Some(pane) = self.file_pane_mut(pane) {
                    pane.reveal(&path, tx);
                }
            }
            Go::Action(action) => self.run_action(action, tx),
        }
        self.show_next_prompt(tx);
    }

    fn run_action(&mut self, action: Action, tx: &mut Tx) {
        let id = self.selected.clone().unwrap_or_default();
        match action {
            Action::NewTerminal => {
                // Showing the terminal starts the first one.
                let another = matches!(self.connections.get(&id),
                    Some(Connection::Connected { terminals, .. }) if !terminals.tabs.is_empty());
                self.switch_session_view(SessionView::Terminal, tx);
                if another {
                    self.new_terminal(tx);
                }
            }
            Action::ShowFiles => self.switch_session_view(SessionView::Files, tx),
            Action::ShowTerminal => self.switch_session_view(SessionView::Terminal, tx),
            Action::OpenExternal => self.open_in_external_terminal(),
            Action::Disconnect => self.disconnect(&id),
            Action::CancelConnect => self.cancel_connect(&id, tx),
            Action::AddServer => self.open_form(None, tx),
            Action::EditServer => self.open_form(Some(&id), tx),
            Action::McpAccess => self.open_mcp_server(id, tx),
            Action::Activity => self.toggle_activity(tx),
            Action::Sidebar => self.toggle_sidebar(),
            Action::CheckForUpdates => self.check_for_updates(tx),
            Action::Update => self.confirm_update(tx),
            Action::Settings => self.open_settings(tx),
        }
    }

    fn find_in_palette(&self, search: &str) -> (Vec<Found>, bool) {
        let search = search.trim();
        let mut found = self.find_servers(search);
        let mut no_files = false;
        if !search.is_empty()
            && let Some(Connection::Connected { files, .. }) = self
                .selected
                .as_ref()
                .and_then(|id| self.connections.get(id))
        {
            let before = found.len();
            found.extend(find_files(&files.remote, search));
            if !files.left().left_waiting {
                found.extend(find_files(files.left(), search));
            }
            no_files = found.len() == before;
        }
        found.extend(self.find_actions(search));
        (found, no_files)
    }

    /// The open ones first, then the pinned ones, and before them the names
    /// that start with the text. The one on screen is no place to go.
    fn find_servers(&self, search: &str) -> Vec<Found> {
        let connected =
            |id: &str| matches!(self.connections.get(id), Some(Connection::Connected { .. }));
        let query = ServerQuery::new(search);
        let lower = search.to_lowercase();
        let mut servers: Vec<_> = self
            .servers
            .iter()
            .filter(|server| query.matches(server))
            .filter(|server| self.selected.as_ref() != Some(&server.id) || !connected(&server.id))
            .map(|server| {
                let starts =
                    !query.is_empty() && server.display_name().to_lowercase().starts_with(&lower);
                (!starts, !connected(&server.id), !server.pinned, server)
            })
            .collect();
        servers.sort_by_key(|(starts, connected, pinned, _)| (*starts, *connected, *pinned));
        servers.truncate(if query.is_empty() {
            SERVERS.0
        } else {
            SERVERS.1
        });
        servers
            .into_iter()
            .map(|(.., server)| Found {
                go: Go::Server(server.id.clone()),
                group: "Servers".into(),
                icon: server_icons::glyph(server.icon.as_deref()),
                label: server.display_name().to_owned(),
                detail: format!("{}@{}", server.user, server.host),
                hint: match self.connections.get(&server.id) {
                    Some(Connection::Connected { .. }) => "Switch",
                    Some(Connection::Connecting { .. }) => "Connecting…",
                    Some(Connection::Disconnecting) => "Disconnecting…",
                    _ => "Connect",
                },
                connected: connected(&server.id),
            })
            .collect()
    }

    fn find_actions(&self, search: &str) -> Vec<Found> {
        let words: Vec<_> = search.split_whitespace().map(str::to_lowercase).collect();
        self.actions()
            .into_iter()
            .filter(|(action, _, label, _)| {
                if words.is_empty() {
                    return matches!(
                        action,
                        Action::NewTerminal
                            | Action::Disconnect
                            | Action::AddServer
                            | Action::Settings
                    );
                }
                let label = label.to_lowercase();
                words.iter().all(|word| label.contains(word))
            })
            .map(|(action, name, label, hint)| Found {
                go: Go::Action(action),
                group: "Actions".into(),
                icon: name.icon(),
                label,
                detail: String::new(),
                hint,
                connected: false,
            })
            .collect()
    }

    /// What can be done now, with the shortcut that also does it.
    fn actions(&self) -> Vec<(Action, IconName, String, &'static str)> {
        let mut actions = Vec::new();
        let mut add = |action, icon, label: &str, hint| {
            actions.push((action, icon, label.to_owned(), hint));
        };
        if let Some(server) = self.selected_server() {
            let name = server.display_name();
            let connection = self.connections.get(&server.id);
            if let Some(Connection::Connected { view, .. }) = connection {
                add(
                    Action::NewTerminal,
                    IconName::SquareTerminal,
                    "New Terminal",
                    shortcut("⌘T", "Ctrl+⇧T"),
                );
                if *view != SessionView::Files {
                    add(
                        Action::ShowFiles,
                        IconName::Folder,
                        "Show Files",
                        SessionView::Files.shortcut(),
                    );
                }
                if *view != SessionView::Terminal {
                    add(
                        Action::ShowTerminal,
                        IconName::SquareTerminal,
                        "Show Terminal",
                        SessionView::Terminal.shortcut(),
                    );
                }
                let external = self.terminals_shared.external.selected();
                add(
                    Action::OpenExternal,
                    IconName::ExternalLink,
                    &external_terminal::action_label("Open", external),
                    "",
                );
                add(
                    Action::Disconnect,
                    IconName::Unplug,
                    &format!("Disconnect {name}"),
                    "",
                );
            }
            if connection.is_some_and(Connection::can_cancel) {
                add(
                    Action::CancelConnect,
                    IconName::Close,
                    &format!("Cancel Connecting to {name}"),
                    "",
                );
            }
            if !matches!(
                connection,
                Some(Connection::Connecting { .. } | Connection::Disconnecting)
            ) {
                add(
                    Action::EditServer,
                    IconName::Pencil,
                    &format!("Edit {name}…"),
                    "",
                );
            }
            if self.mcp_header_status(&server.id).is_visible() {
                add(
                    Action::McpAccess,
                    IconName::Shield,
                    &format!("MCP Access for {name}…"),
                    "",
                );
            }
        }
        add(Action::AddServer, IconName::Plus, "Add Server…", "");
        let activity = if self.dock.activity {
            "Hide Activity"
        } else {
            "Show Activity"
        };
        add(Action::Activity, IconName::Activity, activity, "");
        let sidebar = if self.sidebar_visible {
            "Hide Sidebar"
        } else {
            "Show Sidebar"
        };
        add(
            Action::Sidebar,
            IconName::Sidebar,
            sidebar,
            shortcut("⌘S", "Ctrl+S"),
        );
        match &self.update_state {
            UpdateState::Idle => add(
                Action::CheckForUpdates,
                IconName::RefreshCw,
                "Check for Updates",
                "",
            ),
            UpdateState::Available { release, .. } => add(
                Action::Update,
                IconName::CircleArrowDown,
                &format!("Update to Vela v{}…", release.version),
                "",
            ),
            UpdateState::Checking | UpdateState::Installing { .. } => {}
        }
        add(
            Action::Settings,
            IconName::Settings,
            "Settings…",
            shortcut("⌘,", "Ctrl+,"),
        );
        actions
    }
}

/// The listed items of a pane whose name holds every word, those that start
/// with the text first.
fn find_files(pane: &Pane, search: &str) -> Vec<Found> {
    let lower = search.to_lowercase();
    let words: Vec<_> = lower.split_whitespace().collect();
    let (mut first, mut rest) = (Vec::new(), Vec::new());
    for child in pane.tree.loaded_entries().take(SCANNED) {
        if first.len() == FILES {
            break;
        }
        if !words.iter().all(|word| child.matches(word)) {
            continue;
        }
        if child.display_name.to_lowercase().starts_with(&lower) {
            first.push(child);
        } else if rest.len() < FILES {
            rest.push(child);
        }
    }
    first
        .into_iter()
        .chain(rest)
        .take(FILES)
        .map(|child| {
            let folder = child.path.parent().unwrap_or(Path::new(""));
            Found {
                go: Go::File(pane.id, child.path.to_path_buf()),
                group: format!("Listed Files on {}", pane.title()),
                icon: file_icon(child).icon(),
                label: child.display_name.to_string(),
                detail: abbreviate_path(Path::new(&*pane.source.path_text(folder)), 48),
                hint: "Show",
                connected: false,
            }
        })
        .collect()
}

fn file_icon(child: &Child) -> IconName {
    match child.entry.kind {
        EntryKind::Directory => IconName::Folder,
        EntryKind::Symlink => IconName::Symlink,
        _ if child.is_text => IconName::FileText,
        _ => IconName::File,
    }
}

pub fn view(ws: &Workspace, t: &Theme) -> Option<El> {
    let palette = ws.palette.as_ref()?;
    let window = ws.environment.get();
    let width = WIDTH.min(window.width - 32.);
    let chosen = palette.results.get(palette.chosen);
    let mut list = col()
        .key(LIST)
        .role("listbox")
        .label("Results")
        .child_exit(Transition::none())
        .w_full()
        .shrink()
        .min_h(0.)
        .px(6.)
        .pb(6.)
        .scroll(ScrollSpec::default())
        .on_scroll_offset_state(|s: &mut App, pos: ScrollPos, _: &mut Tx| {
            if let Some(palette) = &mut s.ws.palette {
                palette.scroll = [pos.offset[1], pos.max[1], pos.viewport[1]];
            }
        });
    let mut group = "";
    let highlight = palette
        .search
        .text
        .split_whitespace()
        .filter_map(Filter::new)
        .collect::<Vec<_>>();
    for (index, found) in palette.results.iter().enumerate() {
        if found.group != group {
            group = &found.group;
            list = list.child(
                text(group)
                    .key(format!("palette/group/{group}"))
                    .font(type_::META_MEDIUM)
                    .color(t.secondary_text)
                    .px(8.)
                    .pt(8.)
                    .pb(2.)
                    .truncate(),
            );
        }
        list = list.child(result(
            index,
            found,
            index == palette.chosen,
            &highlight,
            width,
            t,
        ));
    }
    if palette.results.is_empty() {
        list = list.child(
            text("Nothing matches")
                .key("palette/nothing")
                .font(type_::BODY)
                .color(t.secondary_text)
                .px(8.)
                .pt(10.)
                .pb(if palette.no_files { 0. } else { 4. }),
        );
    }
    if palette.no_files {
        list = list.child(
            text("No files found. Only folders you have opened are searched.")
                .key("palette/no-files")
                .font(type_::META)
                .color(t.secondary_text)
                .wrap()
                .px(8.)
                .pt(8.)
                .pb(2.),
        );
    }
    let field = text_input(&palette.search, type_::BODY)
        .key(FIELD)
        .label("Go to a server, a file or an action")
        .single_line()
        .grow(1.)
        .shrink()
        .min_w(0.)
        .h(30.)
        .py(6.)
        .no_focus_ring()
        .color(t.text)
        .placeholder("Go to a server, a file or an action", t.secondary_text)
        .caret(t.accent, t.text_selection)
        .active_descendant(chosen.map(Found::key).unwrap_or_default())
        .edits(|s: &mut App| s.ws.palette.as_mut().map(|palette| &mut palette.search))
        .on_input_change(|s: &mut App, tx: &mut Tx| {
            s.ws.search_palette();
            tx.scroll_to_instant(LIST, 0., 0.);
        })
        .on_input_key(|s: &mut App, event, tx: &mut Tx| {
            match event.key {
                Key::Down => s.ws.move_in_palette(true, tx),
                Key::Up => s.ws.move_in_palette(false, tx),
                Key::Enter => {
                    if let Some(index) = s.ws.palette.as_ref().map(|palette| palette.chosen) {
                        s.ws.run_palette(index, tx);
                    }
                }
                _ => return false,
            }
            true
        });
    let panel = col()
        .key(KEY)
        .role("dialog")
        .label("Go to")
        .child_exit(Transition::none())
        .modal_tx(true, |s: &mut App, tx: &mut Tx| {
            // The reason of a denial closes first, as over Settings.
            if !s.ws.close_mcp_denial(tx) {
                s.ws.close_palette(tx);
            }
        })
        .absolute(((window.width - width) / 2.).round(), TOP)
        .w(width)
        .max_h(MAX_HEIGHT.min(window.height - 2. * TOP - 4.))
        .radius(12.)
        .border(1., t.border)
        .fill(t.raised)
        .shadow(4., 16., t.overlay)
        .child(
            row()
                .key("palette/search")
                .h(42.)
                .w_full()
                .px(14.)
                .gap(8.)
                .items_center()
                .border_sides([0., 0., 1., 0.], t.border)
                .child(sized(IconName::Search, 16.).color(t.secondary_text))
                .child(field)
                .child(
                    text("Esc")
                        .font(type_::META)
                        .color(t.secondary_text)
                        .a11y_hidden(),
                ),
        )
        .child(
            col()
                .key("palette/results")
                .w_full()
                .shrink()
                .min_h(0.)
                .child(list)
                .children(
                    modal::scroll_bar(palette.scroll, t)
                        .map(|bar| bar.pin(None, Some(3.), Some(4.), Some(4.))),
                ),
        );
    Some(motion::pop(panel, -4., t.still))
}

fn result(
    index: usize,
    found: &Found,
    chosen: bool,
    words: &[Filter],
    width: f32,
    t: &Theme,
) -> El {
    let mut label = text(&found.label)
        .key("label")
        .font(type_::BODY)
        .color(t.text)
        .max_w(width * if found.detail.is_empty() { 0.8 } else { 0.6 })
        .truncate();
    if let Some(range) = words.iter().find_map(|word| word.found_in(&found.label)) {
        label = label.text_highlight(TextHighlight::new(range, Theme::fade(t.accent, 0.28)));
    }
    row()
        .key(found.key())
        .role("option")
        .label(if found.detail.is_empty() {
            found.label.clone()
        } else {
            format!("{}, {}", found.label, found.detail)
        })
        .a11y_selected(chosen)
        .h(ROW_H)
        .w_full()
        .px(8.)
        .gap(8.)
        .items_center()
        .radius(6.)
        .fill(if chosen {
            t.selection
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(if chosen { t.selection } else { t.hover })
        .child(icon(found.icon, 16.).key("icon").color(t.text))
        .child(label.a11y_hidden())
        .child(
            text(&found.detail)
                .key("detail")
                .font(type_::META)
                .color(t.secondary_text)
                .grow(1.)
                .shrink()
                .min_w(0.)
                .truncate()
                .a11y_hidden(),
        )
        .children(
            found
                .connected
                .then(|| el().key("dot").child(status_dot(t.success, false))),
        )
        .children((!found.hint.is_empty()).then(|| {
            text(found.hint)
                .key("hint")
                .font(type_::META)
                .color(t.secondary_text)
        }))
        .on_press(move |s: &mut App, tx: &mut Tx| s.ws.run_palette(index, tx))
}
