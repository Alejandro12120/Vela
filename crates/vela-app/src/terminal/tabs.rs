//! A connection's terminal tabs: adding, closing and cycling tabs, the
//! scrollable tab strip, restarting, Run, Open Terminal Here and the external
//! terminal.

use std::{path::PathBuf, sync::Arc};

use rune::{Color, El, KeyEvent, Transition, Tx, row, text};
use vela_core::{Session, run_script_command, shell_quote, terminal_start_command};

use super::{TermPane, input::Shortcut, surface::RunTarget};
use crate::{
    App,
    components::{button::tab_icon_button, session_switch::SessionView},
    external_terminal,
    icons::IconName,
    theme::{Theme, type_},
    workspace::{Connection, Event, Workspace},
};

pub const TAB_WIDTH: f32 = 180.;
pub const STRIP_HEIGHT: f32 = 30.;
const ADD_KEY: &str = "terminal-tabs-add";
pub const STRIP_KEY: &str = "terminal-tabs-scroll";

#[derive(Default)]
pub struct Terminals {
    pub tabs: Vec<TermPane>,
    pub active: Option<u64>,
    pub next_number: usize,
    /// The view was switched since the server was selected, so the one shown
    /// fades in. Selecting another server shows its view at once.
    pub switched: bool,
}

impl Terminals {
    pub fn active(&self) -> Option<&TermPane> {
        let id = self.active?;
        self.tabs.iter().find(|tab| tab.id == id)
    }

    pub fn active_mut(&mut self) -> Option<&mut TermPane> {
        let id = self.active?;
        self.tabs.iter_mut().find(|tab| tab.id == id)
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut TermPane> {
        self.tabs.iter_mut().find(|tab| tab.id == id)
    }
}

/// Preserve the selected tab when another tab closes; otherwise prefer the
/// following neighbour, falling back to the previous one at the end.
pub fn remove_tab<T: Clone + PartialEq>(
    tabs: &mut Vec<T>,
    active: &mut Option<T>,
    tab: &T,
    view: &mut SessionView,
) -> Option<T> {
    let index = tabs.iter().position(|candidate| candidate == tab)?;
    let closed = tabs.remove(index);
    if active.as_ref() == Some(&closed) {
        *active = tabs.get(index.min(tabs.len().saturating_sub(1))).cloned();
    }
    if tabs.is_empty() {
        *view = SessionView::Files;
    }
    Some(closed)
}

pub fn cycle_tab<T: Clone + PartialEq>(tabs: &[T], active: &mut Option<T>, next: bool) {
    if tabs.is_empty() {
        return;
    }
    let index = tabs
        .iter()
        .position(|tab| Some(tab) == active.as_ref())
        .unwrap_or(0);
    let len = tabs.len();
    *active = Some(tabs[(index + if next { 1 } else { len - 1 }) % len].clone());
}

#[cfg(test)]
thread_local! {
    /// What tests run in place of `ssh`: stream sessions have no system SSH.
    pub static TEST_COMMAND: std::cell::RefCell<Option<vela_core::TerminalCommand>> =
        const { std::cell::RefCell::new(None) };
}

/// The `ssh` command running `command` on the session's connection.
pub(crate) fn ssh_command(session: &Session, command: &str) -> vela_core::TerminalCommand {
    #[cfg(test)]
    if let Some(command) = TEST_COMMAND.with(|test| test.borrow().clone()) {
        return command;
    }
    session.terminal_command(command)
}

/// What to scroll to for `active` to be in view: the last tab brings the +
/// button after it along.
fn reveal_key(terminals: &Terminals, active: u64) -> String {
    match terminals.tabs.last() {
        Some(tab) if tab.id == active => ADD_KEY.to_owned(),
        _ => tab_key(active),
    }
}

pub fn tab_key(id: u64) -> String {
    format!("terminal-tab/{id}")
}

pub fn close_key(id: u64) -> String {
    format!("close-terminal/{id}")
}

impl Workspace {
    fn wake_handle(&self) -> Arc<dyn Fn() + Send + Sync> {
        let inbox = self.inbox.clone();
        Arc::new(move || inbox.push(Event::Terminal))
    }

    pub fn terminal(&self, server: &str, id: u64) -> Option<&TermPane> {
        match self.connections.get(server) {
            Some(Connection::Connected { terminals, .. }) => {
                terminals.tabs.iter().find(|tab| tab.id == id)
            }
            _ => None,
        }
    }

    pub fn terminal_mut(&mut self, server: &str, id: u64) -> Option<&mut TermPane> {
        match self.connections.get_mut(server) {
            Some(Connection::Connected { terminals, .. }) => terminals.get_mut(id),
            _ => None,
        }
    }

    /// The remote folder new terminals start in: the remote pane's folder.
    pub fn remote_directory(&self, server: &str) -> Option<PathBuf> {
        match self.connections.get(server) {
            Some(Connection::Connected { files, .. }) => Some(files.remote.directory().to_owned()),
            _ => None,
        }
    }

    fn start_command(session: &Session, directory: &std::path::Path) -> vela_core::TerminalCommand {
        let command = terminal_start_command(&vela_core::path::remote_text(directory));
        ssh_command(session, &command)
    }

    /// Adds a tab (not yet started) and selects it.
    pub fn add_terminal(&mut self, server: &str) -> Option<u64> {
        let wake = self.wake_handle();
        let shared = &mut self.terminals_shared;
        let id = shared.next_id;
        let Some(Connection::Connected { terminals, .. }) = self.connections.get_mut(server) else {
            return None;
        };
        shared.next_id += 1;
        terminals.next_number += 1;
        let imported = shared.imported.clone();
        let mut pane = TermPane::new(
            id,
            terminals.next_number,
            &imported,
            shared.effective_size(imported.size),
            wake,
        );
        if let Some(theme) = shared.theme {
            pane.set_palette(theme, shared.color_source);
        }
        pane.set_glassy(shared.glassy);
        terminals.tabs.push(pane);
        terminals.active = Some(id);
        Some(id)
    }

    fn start_terminal(&mut self, server: &str, id: u64, command: vela_core::TerminalCommand) {
        let shared = &self.terminals_shared;
        let imported = shared.imported.clone();
        let size = shared.effective_size(imported.size);
        let theme = shared.theme.unwrap_or_default();
        if let Some(Connection::Connected { terminals, .. }) = self.connections.get_mut(server)
            && let Some(pane) = terminals.get_mut(id)
        {
            pane.start(command, &imported, size, theme);
        }
    }

    /// The active tab, created and started if the connection has none.
    fn terminal_for(&mut self, server: &str) -> Option<u64> {
        if let Some(Connection::Connected { terminals, .. }) = self.connections.get(server)
            && let Some(id) = terminals.active
        {
            return Some(id);
        }
        self.add_terminal(server)
    }

    /// The active terminal of the selected connection while it has focus.
    pub fn focused_terminal_mut(&mut self) -> Option<&mut TermPane> {
        let server = self.selected.clone()?;
        match self.connections.get_mut(&server) {
            Some(Connection::Connected {
                terminals, view, ..
            }) if *view == SessionView::Terminal => {
                terminals.active_mut().filter(|pane| pane.focused())
            }
            _ => None,
        }
    }

    pub fn focus_terminal(&self, tx: &mut Tx) {
        if let Some(id) = self.selected.as_ref()
            && let Some(Connection::Connected {
                terminals, view, ..
            }) = self.connections.get(id)
            && *view == SessionView::Terminal
            && let Some(active) = terminals.active
        {
            if terminals.tabs.len() > 1 {
                tx.scroll_into_view_in(STRIP_KEY, reveal_key(terminals, active));
            }
            tx.focus(format!("terminal/{active}"), false);
        }
    }

    fn blocked(&self) -> bool {
        self.dialog.is_some() || self.settings_page.open || self.palette.is_some()
    }

    /// Cmd+T / Ctrl+Shift+T and the + buttons.
    pub fn new_terminal(&mut self, tx: &mut Tx) {
        if self.blocked() {
            return;
        }
        let Some(server) = self.selected.clone() else {
            return;
        };
        let Some(Connection::Connected { view, session, .. }) = self.connections.get(&server)
        else {
            return;
        };
        if *view != SessionView::Terminal {
            return;
        }
        let session = session.clone();
        let directory = self.remote_directory(&server).unwrap_or_default();
        let Some(id) = self.add_terminal(&server) else {
            return;
        };
        self.start_terminal(&server, id, Self::start_command(&session, &directory));
        self.focus_terminal(tx);
    }

    /// Opens a new tab running `command` (a shell already in the chosen
    /// folder) and shows it, from the Files view or the Terminal view.
    pub fn open_terminal_here(&mut self, server: &str, command: &str, tx: &mut Tx) {
        if self.blocked() {
            return;
        }
        let Some(Connection::Connected { session, .. }) = self.connections.get(server) else {
            return;
        };
        let ssh = ssh_command(session, command);
        let Some(id) = self.add_terminal(server) else {
            return;
        };
        self.start_terminal(server, id, ssh);
        self.switch_session_view(SessionView::Terminal, tx);
    }

    pub fn restart_terminal(&mut self, server: &str, id: u64, tx: &mut Tx) {
        let Some(Connection::Connected { session, .. }) = self.connections.get(server) else {
            return;
        };
        let session = session.clone();
        let directory = self.remote_directory(server).unwrap_or_default();
        self.start_terminal(server, id, Self::start_command(&session, &directory));
        tx.focus(format!("terminal/{id}"), false);
    }

    pub fn close_terminal(&mut self, server: &str, id: u64, tx: &mut Tx) {
        let selected = self.selected.as_deref() == Some(server);
        let blocked = self.blocked();
        let Some(Connection::Connected {
            terminals, view, ..
        }) = self.connections.get_mut(server)
        else {
            return;
        };
        let focus_terminal = *view == SessionView::Terminal && terminals.active == Some(id);
        let mut ids: Vec<u64> = terminals.tabs.iter().map(|tab| tab.id).collect();
        if remove_tab(&mut ids, &mut terminals.active, &id, view).is_none() {
            return;
        }
        if let Some(index) = terminals.tabs.iter().position(|tab| tab.id == id) {
            let mut closed = terminals.tabs.remove(index);
            closed.stop();
        }
        if let Some(active) = terminals.active {
            tx.scroll_into_view_in(STRIP_KEY, reveal_key(terminals, active));
        }
        if terminals.tabs.is_empty() {
            *view = SessionView::Files;
            terminals.switched = false;
        }
        if focus_terminal && selected && !blocked {
            self.focus_session(tx);
        }
    }

    pub fn cycle_terminal(&mut self, next: bool, tx: &mut Tx) {
        if self.blocked() {
            return;
        }
        let Some(server) = self.selected.clone() else {
            return;
        };
        let Some(Connection::Connected {
            terminals, view, ..
        }) = self.connections.get_mut(&server)
        else {
            return;
        };
        if *view != SessionView::Terminal || terminals.tabs.is_empty() {
            return;
        }
        let ids: Vec<u64> = terminals.tabs.iter().map(|tab| tab.id).collect();
        cycle_tab(&ids, &mut terminals.active, next);
        self.focus_terminal(tx);
    }

    pub fn select_terminal(&mut self, server: &str, id: u64, tx: &mut Tx) {
        if let Some(Connection::Connected { terminals, .. }) = self.connections.get_mut(server) {
            terminals.active = Some(id);
        }
        self.focus_terminal(tx);
    }

    /// Switches the selected connection between Files and Terminal, starting
    /// the first terminal on the way.
    pub fn switch_session_view(&mut self, target: SessionView, tx: &mut Tx) {
        if self.blocked() {
            return;
        }
        let Some(server) = self.selected.clone() else {
            return;
        };
        let Some(Connection::Connected {
            view, terminals, ..
        }) = self.connections.get_mut(&server)
        else {
            return;
        };
        if *view != target {
            *view = target;
            terminals.switched = true;
        }
        if target == SessionView::Terminal {
            let Some(id) = self.terminal_for(&server) else {
                return;
            };
            if self
                .terminal(&server, id)
                .is_some_and(|pane| !pane.started())
                && let Some(Connection::Connected { session, .. }) = self.connections.get(&server)
            {
                let session = session.clone();
                let directory = self.remote_directory(&server).unwrap_or_default();
                self.start_terminal(&server, id, Self::start_command(&session, &directory));
            }
        }
        self.focus_session(tx);
    }

    /// `VELA_DEV_VIEW=terminal`: the Terminal view with
    /// `VELA_DEV_TERMINAL_TABS` started tabs.
    pub fn open_dev_terminals(&mut self, server: &str, tx: &mut Tx) {
        let Some(Connection::Connected { view, session, .. }) = self.connections.get_mut(server)
        else {
            return;
        };
        *view = SessionView::Terminal;
        let session = session.clone();
        let directory = self.remote_directory(server).unwrap_or_default();
        for _ in 0..crate::dev::terminal_tabs() {
            if let Some(id) = self.add_terminal(server) {
                self.start_terminal(server, id, Self::start_command(&session, &directory));
            }
        }
        if self.selected.as_deref() == Some(server)
            && let Some(Connection::Connected { terminals, .. }) = self.connections.get(server)
            && let Some(active) = terminals.active
        {
            tx.focus_when_shown(format!("terminal/{active}"), false);
        }
    }

    /// Focuses what the selected connection shows: its terminal, or the left
    /// file list.
    pub fn focus_session(&self, tx: &mut Tx) {
        if let Some(id) = self.selected.as_ref()
            && let Some(Connection::Connected { view, files, .. }) = self.connections.get(id)
            && *view == SessionView::Files
        {
            tx.focus(files.left().list_key(), false);
            return;
        }
        self.focus_terminal(tx);
    }

    /// Runs a remote file in the terminal: at the prompt when it is idle at
    /// a shell, or in a new tab when it shows a full-screen program.
    pub fn run_remote(
        &mut self,
        server: &str,
        directory: &str,
        name: &str,
        executable: bool,
        tx: &mut Tx,
    ) -> Result<(), String> {
        let Some(Connection::Connected { session, .. }) = self.connections.get(server) else {
            return Ok(());
        };
        let session = session.clone();
        let command =
            run_script_command(directory, name, executable).map_err(|error| error.to_string())?;
        let Some(mut id) = self.terminal_for(server) else {
            return Ok(());
        };
        let target = self
            .terminal(server, id)
            .map_or(RunTarget::Start, TermPane::run_target);
        if target == RunTarget::NewTab
            && let Some(new) = self.add_terminal(server)
        {
            id = new;
        }
        let runner = if executable { "" } else { "sh " };
        if target != RunTarget::Prompt {
            self.start_terminal(server, id, ssh_command(&session, &command));
        } else {
            if directory.chars().chain(name.chars()).any(char::is_control) {
                return Err(format!(
                    "The filename contains control characters. Use “{}”.",
                    external_terminal::action_label(
                        "Run",
                        self.terminals_shared.external.selected()
                    ),
                ));
            }
            let command = format!(
                "cd -- {} && {runner}{}\r",
                shell_quote(directory),
                shell_quote(&format!("./{name}")),
            );
            if let Some(pane) = self.terminal_mut(server, id) {
                pane.command(command);
            }
        }
        self.switch_session_view(SessionView::Terminal, tx);
        Ok(())
    }

    /// "Open in …": a separate SSH channel in the external terminal, in the
    /// remote pane's folder.
    pub fn open_in_external_terminal(&mut self) {
        let Some(server) = self.selected.clone() else {
            return;
        };
        let Some(Connection::Connected {
            session, terminals, ..
        }) = self.connections.get(&server)
        else {
            return;
        };
        let directory = self.remote_directory(&server).unwrap_or_default();
        let ssh = Self::start_command(session, &directory);
        let tab = terminals.active;
        let external = self.terminals_shared.external.selected().cloned();
        self.inbox.spawn("external-terminal", move || {
            let result = crate::worker::block_on(external_terminal::launch(external, &ssh));
            Event::ExternalTerminal {
                server,
                tab,
                result,
            }
        });
    }

    /// A key while a terminal has focus: its shortcuts, the workspace's
    /// chords, then the bytes for the shell.
    pub fn terminal_key(&mut self, server: &str, id: u64, event: &KeyEvent, tx: &mut Tx) -> bool {
        if self
            .terminal(server, id)
            .is_some_and(|pane| pane.marked.is_some())
        {
            return true;
        }
        if let Some(shortcut) = super::input::shortcut(event) {
            self.terminal_shortcut(server, id, shortcut, tx);
            return true;
        }
        if super::input::workspace_chord(event) {
            return false;
        }
        let Some(pane) = self.terminal_mut(server, id) else {
            return false;
        };
        let Some(bytes) = pane.key_bytes(event) else {
            // Leave other chords (Super, app shortcuts) to the window.
            return false;
        };
        pane.input(bytes);
        true
    }

    fn terminal_shortcut(&mut self, server: &str, id: u64, shortcut: Shortcut, tx: &mut Tx) {
        match shortcut {
            Shortcut::Copy => {
                if let Some(pane) = self.terminal(server, id) {
                    pane.copy(tx);
                }
            }
            Shortcut::Paste => {
                let server = server.to_owned();
                tx.read_clipboard(move |s: &mut App, content, _| {
                    if let Some(pane) = s.ws.terminal_mut(&server, id) {
                        pane.paste(content.text());
                    }
                });
            }
            Shortcut::SelectAll => {
                if let Some(pane) = self.terminal_mut(server, id) {
                    pane.select_all();
                }
            }
            Shortcut::Grow | Shortcut::Shrink | Shortcut::Reset => {
                let Some(imported) = self.terminal(server, id).map(TermPane::imported_size) else {
                    return;
                };
                let shared = &mut self.terminals_shared;
                let changed = match shortcut {
                    Shortcut::Grow => shared.adjust(imported, 1.),
                    Shortcut::Shrink => shared.adjust(imported, -1.),
                    _ => shared.reset(imported),
                };
                if changed {
                    self.apply_font_size(tx);
                }
            }
            Shortcut::NewTab => self.new_terminal(tx),
            Shortcut::CloseTab => {
                if !self.blocked() {
                    self.close_terminal(server, id, tx);
                }
            }
            Shortcut::NextTab => self.cycle_terminal(true, tx),
            Shortcut::PreviousTab => self.cycle_terminal(false, tx),
        }
    }

    fn each_terminal(&mut self, mut f: impl FnMut(&mut TermPane)) {
        for connection in self.connections.values_mut() {
            if let Connection::Connected { terminals, .. } = connection {
                terminals.tabs.iter_mut().for_each(&mut f);
            }
        }
    }

    /// Applies the shared font size to every terminal and saves it after
    /// half a second, unless a dev override holds the run.
    pub fn apply_font_size(&mut self, tx: &mut Tx) {
        let shared = &self.terminals_shared;
        let font_override = shared.font_override;
        self.each_terminal(|pane| {
            let size = font_override.unwrap_or(pane.imported_size());
            pane.apply_font_size(size);
        });
        if self.terminals_shared.dev_font || self.settings.terminal_font_size == font_override {
            return;
        }
        self.settings.terminal_font_size = font_override;
        self.terminals_shared.font_generation += 1;
        let generation = self.terminals_shared.font_generation;
        let _ = tx;
        self.inbox.spawn("font-size-debounce", move || {
            std::thread::sleep(std::time::Duration::from_millis(500));
            Event::SaveFontSize(generation)
        });
    }

    /// Settings → Terminal → Reload, the source or external terminal
    /// changing, and startup: rereads the configuration off the UI thread
    /// and applies it to every open terminal.
    pub fn read_terminal_config(&mut self) {
        self.terminals_shared.config_generation += 1;
        let generation = self.terminals_shared.config_generation;
        let source = self.settings.terminal_config;
        let external = self
            .terminals_shared
            .external
            .selected()
            .and_then(|installed| installed.preset.config_source());
        self.inbox.spawn("terminal-config", move || {
            Event::TerminalConfig(
                generation,
                Box::new(vela_terminal::imported::load(source, external)),
            )
        });
    }

    pub fn terminal_config_read(
        &mut self,
        generation: u64,
        config: vela_terminal::imported::ImportedConfig,
    ) {
        if self.terminals_shared.config_generation != generation {
            return;
        }
        let shared = &mut self.terminals_shared;
        shared.imported = std::rc::Rc::new(config.clone());
        let font_override = shared.font_override;
        let theme = shared.theme.unwrap_or_default();
        self.each_terminal(|pane| {
            pane.reload(config.clone(), font_override.unwrap_or(config.size), theme);
        });
        self.resolve_terminal_family();
    }

    /// The theme's terminal colours or glass changed: every terminal takes
    /// the new palette live, keeping its PTY.
    pub fn set_terminal_theme(
        &mut self,
        theme: vela_core::appearance::TerminalColors,
        glassy: bool,
    ) {
        let shared = &mut self.terminals_shared;
        if shared.theme == Some(theme) && shared.glassy == glassy {
            return;
        }
        shared.theme = Some(theme);
        shared.glassy = glassy;
        let source = shared.color_source;
        self.each_terminal(|pane| {
            pane.set_palette(theme, source);
            pane.set_glassy(glassy);
        });
    }

    /// Settings → Terminal → Colors: every terminal takes the theme's or the
    /// imported colours live.
    pub fn set_color_source(&mut self, source: vela_core::settings::TerminalColorSource) {
        self.terminals_shared.color_source = source;
        let theme = self.terminals_shared.theme.unwrap_or_default();
        self.each_terminal(|pane| pane.set_palette(theme, source));
    }

    /// Drains every terminal's signals; closes tabs whose shell exited
    /// cleanly. True when anything needs a frame.
    pub fn poll_terminals(&mut self, tx: &mut Tx) -> bool {
        let selected = self.selected.clone();
        let mut changed = false;
        let mut exited = Vec::new();
        for (server, connection) in &mut self.connections {
            let Connection::Connected {
                terminals, view, ..
            } = connection
            else {
                continue;
            };
            let shown = selected.as_ref() == Some(server) && *view == SessionView::Terminal;
            let active = terminals.active;
            for pane in &mut terminals.tabs {
                pane.set_selected(shown && active == Some(pane.id));
                let (redraw, lifecycle) = pane.poll();
                changed |= redraw;
                if lifecycle.exited {
                    exited.push((server.clone(), pane.id));
                }
            }
        }
        for (server, id) in exited {
            self.close_terminal(&server, id, tx);
            changed = true;
        }
        changed
    }
}

/// The tab strip for two or more tabs: 180 px tabs that scroll sideways,
/// the active one joined to the terminal below in its colours, then the +
/// button and a filler carrying the strip's bottom border.
pub fn strip(server: &str, terminals: &Terminals, t: &Theme) -> Option<El> {
    if terminals.tabs.len() < 2 {
        return None;
    }
    let mut strip = row()
        .key(STRIP_KEY)
        .child_exit(Transition::none())
        .w_full()
        .h(STRIP_HEIGHT)
        .min_w(0.)
        .items_center()
        .scroll_x()
        // Tabs past an edge show as a fade over it.
        .scroll_fade(rune::ScrollFade::strength(24.));
    for tab in &terminals.tabs {
        let active = terminals.active == Some(tab.id);
        let (background, foreground) = tab.strip_colors();
        let (background, foreground) =
            (t.content(Color::srgb(background)), Color::srgb(foreground));
        let mut control = *t;
        if active {
            control.text = foreground;
            control.secondary_text = foreground;
        }
        let id = tab.id;
        let select_server = server.to_owned();
        let close_server = server.to_owned();
        let middle_server = server.to_owned();
        let label = tab.label();
        let mut item = row()
            .key(tab_key(id))
            .role("tab")
            .label(label.clone())
            .checked(active)
            .hover_group()
            .h_full()
            .w(TAB_WIDTH)
            .items_center()
            .gap(4.)
            .px(8.)
            .on_press(move |s: &mut App, tx: &mut Tx| s.ws.select_terminal(&select_server, id, tx))
            .on_middle_press(move |s: &mut App, tx: &mut Tx| {
                s.ws.close_terminal(&middle_server, id, tx)
            });
        item = if active {
            item.fill(background).corners([6., 6., 0., 0.])
        } else {
            item.fill(t.chrome(t.panel))
                .border_sides([0., 0., 1., 0.], t.border)
                .hover_fill(t.chrome(t.hover))
        };
        if tab.failed() {
            item = item.child(text("•").key("failed").font(type_::META).color(t.danger));
        }
        item = item.child(
            text(label)
                .key("label")
                .font(type_::META)
                .color(if active { foreground } else { t.secondary_text })
                .grow(1.)
                .shrink()
                .min_w(0.)
                .truncate()
                .a11y_hidden(),
        );
        let mut close = tab_icon_button(close_key(id), "Close Terminal", IconName::Close, &control)
            .help(format!(
                "Close Terminal · {}",
                crate::keys::shortcut("⌘W", "Ctrl+⇧W")
            ))
            .on_press(move |s: &mut App, tx: &mut Tx| s.ws.close_terminal(&close_server, id, tx));
        if !active {
            close = close.group_opacity(0., 1.);
        }
        strip = strip.child(item.child(close));
    }
    let mut add = row()
        .key(ADD_KEY)
        .h_full()
        .items_center()
        .px(4.)
        .border_sides([0., 0., 1., 0.], t.border)
        .fill(t.chrome(t.panel));
    add = add.child(
        tab_icon_button("add-terminal-tab", "New Terminal", IconName::Plus, t)
            .help(format!(
                "New Terminal · {}",
                crate::keys::shortcut("⌘T", "Ctrl+⇧T")
            ))
            .on_press(|s: &mut App, tx: &mut Tx| s.ws.new_terminal(tx)),
    );
    strip = strip.child(add).child(
        rune::el()
            .key("terminal-tabs-space")
            .h_full()
            .grow(1.)
            .border_sides([0., 0., 1., 0.], t.border)
            .fill(t.chrome(t.panel)),
    );
    Some(strip)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_tabs_keeps_selection_or_focuses_adjacent() {
        let mut tabs = vec![1, 2, 3, 4];
        let mut active = Some(2);
        let mut view = SessionView::Terminal;
        assert_eq!(remove_tab(&mut tabs, &mut active, &4, &mut view), Some(4));
        assert_eq!(active, Some(2));
        remove_tab(&mut tabs, &mut active, &2, &mut view);
        assert_eq!(active, Some(3));
        remove_tab(&mut tabs, &mut active, &3, &mut view);
        assert_eq!(active, Some(1));
        remove_tab(&mut tabs, &mut active, &1, &mut view);
        assert!(tabs.is_empty());
        assert_eq!(active, None);
        assert!(view == SessionView::Files);
        assert_eq!(remove_tab(&mut tabs, &mut active, &1, &mut view), None);
    }

    #[test]
    fn cycling_wraps_and_servers_keep_independent_selections() {
        let a = vec![1, 2, 3];
        let b = vec![4, 5];
        let mut active_a = Some(1);
        let mut active_b = Some(4);
        cycle_tab(&a, &mut active_a, false);
        assert_eq!(active_a, Some(3));
        cycle_tab(&a, &mut active_a, true);
        assert_eq!(active_a, Some(1));
        cycle_tab(&b, &mut active_b, true);
        assert_eq!(active_b, Some(5));
        assert_eq!(active_a, Some(1));
        cycle_tab::<i32>(&[], &mut None, true);
    }
}
