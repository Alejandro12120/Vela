//! The workspace's side of the Files view: finding panes, the shared column
//! layout, the left pane's source picker and what panes ask of the rest of
//! the app. GPUI's `Workspace::choose_left`, `sync_left`,
//! `update_left_dependents`, `wire_remote_pane` and `Panes::new`.

use std::{path::PathBuf, time::Duration};

use rune::Tx;
use vela_core::{Session, settings::SortColumn};

use super::{
    Files, Pane, PaneOut, Source,
    menu::Action,
    permissions::{PermissionsDialog, Target},
    transfers::Deletion,
    view::Picker,
};
use crate::{
    dev,
    workspace::{Connection, Workspace},
};

impl Workspace {
    pub fn files(&self, server: &str) -> Option<&Files> {
        match self.connections.get(server) {
            Some(Connection::Connected { files, .. }) => Some(files),
            _ => None,
        }
    }

    pub fn files_mut(&mut self, server: &str) -> Option<&mut Files> {
        match self.connections.get_mut(server) {
            Some(Connection::Connected { files, .. }) => Some(files),
            _ => None,
        }
    }

    /// The server whose Files view holds pane `id`.
    pub fn pane_owner(&self, id: u64) -> Option<String> {
        self.connections
            .iter()
            .find_map(|(server, connection)| match connection {
                Connection::Connected { files, .. } if files.pane(id).is_some() => {
                    Some(server.clone())
                }
                _ => None,
            })
    }

    pub fn files_for_pane(&mut self, id: u64) -> Option<&mut Files> {
        self.connections
            .values_mut()
            .find_map(|connection| match connection {
                Connection::Connected { files, .. } if files.pane(id).is_some() => {
                    Some(&mut **files)
                }
                _ => None,
            })
    }

    pub fn file_pane(&self, id: u64) -> Option<&Pane> {
        self.connections
            .values()
            .find_map(|connection| match connection {
                Connection::Connected { files, .. } => files.pane(id),
                _ => None,
            })
    }

    pub fn is_own_drag(&self, id: u64, paths: &[PathBuf]) -> bool {
        self.connections.values().any(|connection| {
            matches!(connection, Connection::Connected { files, .. }
                if files.pane(id).is_some() && files.is_own_drag(paths))
        })
    }

    /// The window lost the focus. With focus following the pointer, that is
    /// how a payload drag hears that it left the window, before Rune cancels it.
    pub fn files_blurred(&mut self) {
        for connection in self.connections.values() {
            if let Connection::Connected { files, .. } = connection
                && let Some((id, paths)) = &files.payload_drag
                && let Some(pane) = files.pane(*id)
            {
                pane.drag_left_window(paths);
            }
        }
    }

    pub fn file_pane_mut(&mut self, id: u64) -> Option<&mut Pane> {
        self.files_for_pane(id)?.pane_mut(id)
    }

    /// A new connection's Files view, with the `VELA_DEV_*` actions armed.
    pub fn new_files(
        &mut self,
        id: &str,
        name: &str,
        session: Session,
        path: PathBuf,
    ) -> Box<Files> {
        let memory = self.pane_memory.entry(id.to_owned()).or_default().clone();
        let mut files = Files::new(
            session,
            name,
            path,
            memory,
            self.inbox.sibling(),
            self.finder.clone(),
        );
        files.remote.server_id = Some(id.to_owned());
        let sort = self.files_layout.pane(false).sort;
        files.remote.tree.set_sort(sort);
        files.local.tree.set_sort(self.files_layout.pane(true).sort);
        Box::new(files)
    }

    /// F5 or the toolbar's copy button.
    pub fn copy_to_other(&mut self, id: u64, tx: &mut Tx) {
        if let Some(files) = self.files_for_pane(id)
            && let Some(sources) = files
                .pane(id)
                .map(|pane| pane.tree.selected_paths().to_vec())
        {
            files.copy_between(id, sources, None);
        }
        self.dispatch_files(tx);
    }

    /// A click on a column header.
    pub fn sort_files(&mut self, left: bool, column: SortColumn, tx: &mut Tx) {
        if self.files_layout.drag.is_some() {
            return;
        }
        self.files_layout.sort_by(left, column);
        self.apply_files_sort();
        self.save_files_layout(tx);
    }

    fn apply_files_sort(&mut self) {
        let left = self.files_layout.pane(true).sort;
        let right = self.files_layout.pane(false).sort;
        for connection in self.connections.values_mut() {
            if let Connection::Connected { files, .. } = connection {
                for pane in files.panes_mut() {
                    let sort = if pane.left { left } else { right };
                    if pane.tree.sort != sort {
                        pane.tree.set_sort(sort);
                        pane.check_copy_selection();
                    }
                }
            }
        }
    }

    /// Saves `[files]` once a drag or a sort committed a change.
    pub fn save_files_layout(&mut self, _: &mut Tx) {
        if self.files_layout.commit == self.files_saved {
            return;
        }
        self.files_saved = self.files_layout.commit;
        self.settings.files = self.files_layout.settings;
        if let Some(dir) = self.dir.clone() {
            self.save_settings(&dir);
        }
    }

    // ----- The left pane's source -----

    /// The picker in the left pane's footer for the connection `owner`.
    pub fn left_picker(&self, owner: &str) -> Picker {
        let selected = self.left_sources.get(owner);
        let server = selected.and_then(|id| self.servers.iter().find(|server| &server.id == id));
        let connecting = selected
            .and_then(|id| self.connections.get(id))
            .is_some_and(|state| matches!(state, Connection::Connecting { .. }));
        let name = server.map_or(if connecting { "server" } else { "Local" }, |server| {
            server.display_name()
        });
        let label = if connecting {
            format!("Connecting to {name}…")
        } else {
            name.to_owned()
        };
        let choices = (self.left_menu.as_deref() == Some(owner)).then(|| {
            std::iter::once((None, "Local".to_owned(), None))
                .chain(
                    self.servers
                        .iter()
                        .filter(|server| server.id != owner)
                        .map(|server| {
                            (
                                Some(server.id.clone()),
                                server.display_name().to_owned(),
                                Some(format!("{}@{}", server.user, server.host)),
                            )
                        }),
                )
                .collect()
        });
        Picker {
            label,
            selected: selected.cloned(),
            choices,
        }
    }

    pub fn toggle_left_menu(&mut self, pane: u64, tx: &mut Tx) {
        if self.left_menu.is_some() {
            self.close_left_menu(tx);
            return;
        }
        let Some(owner) = self.pane_owner(pane) else {
            return;
        };
        let selected = self.left_sources.get(&owner).cloned();
        let current = if selected.is_none() {
            0
        } else {
            self.servers
                .iter()
                .filter(|server| server.id != owner)
                .position(|server| Some(&server.id) == selected.as_ref())
                .map_or(0, |index| index + 1)
        };
        self.left_menu = Some(owner);
        tx.focus_when_shown(format!("left-source-option/{current}"), false);
    }

    pub fn close_left_menu(&mut self, tx: &mut Tx) {
        if self.left_menu.take().is_some() {
            tx.focus("left-source", false);
        }
    }

    pub fn choose_left(&mut self, source: Option<String>, tx: &mut Tx) {
        let Some(owner) = self.left_menu.take() else {
            return;
        };
        tx.focus("left-source", false);
        self.choose_left_for(&owner, source, tx);
    }

    pub fn choose_left_for(&mut self, owner: &str, source: Option<String>, tx: &mut Tx) {
        if self.selected.as_deref() != Some(owner)
            || self.saving
            || !matches!(
                self.connections.get(owner),
                Some(Connection::Connected { .. })
            )
        {
            return;
        }
        match source {
            Some(id) if id != owner && self.servers.iter().any(|server| server.id == id) => {
                if matches!(self.connections.get(&id), Some(Connection::Disconnecting)) {
                    return;
                }
                self.left_sources.insert(owner.to_owned(), id.clone());
                self.connect(&id, tx);
                if !matches!(
                    self.connections.get(&id),
                    Some(Connection::Connecting { .. } | Connection::Connected { .. })
                ) {
                    self.left_sources.remove(owner);
                }
            }
            Some(_) => return,
            None => {
                self.left_sources.remove(owner);
            }
        }
        self.sync_left(owner);
    }

    pub fn sync_left(&mut self, owner: &str) {
        let choice = self.left_sources.get(owner);
        let waiting = choice.is_some_and(|id| {
            matches!(
                self.connections.get(id),
                Some(Connection::Connecting { .. })
            )
        });
        let source = choice.and_then(|id| {
            let server = self.servers.iter().find(|server| server.id == *id)?;
            let Connection::Connected { session, files, .. } = self.connections.get(id)? else {
                return None;
            };
            Some((
                server.id.clone(),
                server.display_name().to_owned(),
                session.clone(),
                files.initial_remote_path.clone(),
            ))
        });
        let sort = self.files_layout.pane(true).sort;
        if let Some(files) = self.files_mut(owner) {
            files.set_left(source, waiting);
            files.left_mut().tree.set_sort(sort);
        }
    }

    /// Server `id` connected or went away: left panes showing it follow.
    pub fn update_left_dependents(&mut self, id: &str, connected: bool) {
        let owners: Vec<_> = self
            .left_sources
            .iter()
            .filter(|(_, source)| source.as_str() == id)
            .map(|(owner, _)| owner.clone())
            .collect();
        for owner in owners {
            if !connected {
                self.left_sources.remove(&owner);
            }
            self.sync_left(&owner);
        }
    }

    /// The connection `id` ended: its cut, its left-pane uses and its picker.
    pub fn files_disconnected(&mut self, id: &str, session: &Session) {
        self.finder.borrow_mut().forget_session(session);
        if self.left_menu.as_deref() == Some(id) {
            self.left_menu = None;
        }
        self.update_left_dependents(id, false);
    }

    /// A connection finished: its left pane, `VELA_DEV_LEFT` and its edits.
    pub fn files_connected(&mut self, id: &str, tx: &mut Tx) {
        self.update_left_dependents(id, true);
        self.sync_left(id);
        if let Some(server) = self.servers.iter().find(|server| server.id == id)
            && dev::autoconnect().as_deref() == Some(server.display_name())
            && let Some(name) = dev::left_source()
            && let Some(left) = self
                .servers
                .iter()
                .find(|left| left.id != id && left.display_name() == name)
        {
            let left = left.id.clone();
            self.choose_left_for(id, Some(left), tx);
        }
        self.edits_connected(id, tx);
    }

    // ----- What panes ask for -----

    pub fn dismiss_file_menu(&mut self, id: u64, tx: &mut Tx) {
        if let Some(pane) = self.file_pane_mut(id) {
            pane.dismiss_menu();
            tx.focus(pane.list_key(), false);
        }
    }

    pub fn file_menu_action(&mut self, id: u64, action: Action, tx: &mut Tx) {
        if let Some(pane) = self.file_pane_mut(id) {
            pane.menu_action(action, tx);
        }
        self.dispatch_files(tx);
    }

    /// Paths read from the clipboard for a paste into pane `id`.
    pub fn finder_paste_paths(
        &mut self,
        id: u64,
        paths: Vec<PathBuf>,
        destination: PathBuf,
        tx: &mut Tx,
    ) {
        if let Some(pane) = self.file_pane_mut(id) {
            pane.paste_paths(paths, destination);
        }
        self.dispatch_files(tx);
    }

    pub fn apply_permissions(&mut self, server: &str, tx: &mut Tx) {
        if let Some(files) = self.files_mut(server) {
            let inbox = files.inbox.clone();
            if let Some(dialog) = files.transfers.permissions.as_mut() {
                dialog.apply(&inbox, tx);
            }
        }
    }

    pub fn cancel_permissions(&mut self, server: &str, tx: &mut Tx) {
        let Some(files) = self.files_mut(server) else {
            return;
        };
        let Some(dialog) = files.transfers.permissions.as_mut() else {
            return;
        };
        if dialog.cancel() {
            let pane = dialog.pane();
            files.transfers.permissions = None;
            if let Some(pane) = files.pane(pane) {
                tx.focus(pane.list_key(), false);
            }
        }
    }

    /// Carries out what panes asked of the workspace since the last call.
    pub fn dispatch_files(&mut self, tx: &mut Tx) {
        loop {
            let mut work = Vec::new();
            for (owner, connection) in &mut self.connections {
                if let Connection::Connected { files, .. } = connection {
                    for pane in files.panes_mut() {
                        if !pane.out.is_empty() {
                            work.push((owner.clone(), pane.id, std::mem::take(&mut pane.out)));
                        }
                    }
                }
            }
            if work.is_empty() {
                return;
            }
            for (owner, pane, outs) in work {
                for out in outs {
                    self.pane_out(&owner, pane, out, tx);
                }
            }
        }
    }

    fn pane_out(&mut self, owner: &str, id: u64, out: PaneOut, tx: &mut Tx) {
        let editor = self.settings.editor.clone();
        let external = self.terminals_shared.external.selected().cloned();
        let Some(files) = self.files_mut(owner) else {
            return;
        };
        let Some(pane) = files.pane(id) else {
            return;
        };
        // The server this pane shows: the connection's own, or the left
        // pane's other server.
        let server = pane.server_id.clone();
        match out {
            PaneOut::OpenLocal(path) => {
                let inbox = files.inbox.clone();
                inbox.spawn("open-local", move || {
                    let result = dev::open_file(&path, editor.as_deref());
                    Box::new(move |files: &mut Files, _: &mut Tx| {
                        if let Err(error) = result
                            && let Some(pane) = files.pane_mut(id)
                        {
                            pane.report_error(error.to_string());
                        }
                    })
                });
            }
            PaneOut::Edit(path) => {
                if let Some(server) = server {
                    self.open_edit(&server, path, tx);
                }
            }
            PaneOut::Run {
                directory,
                name,
                executable,
            } => {
                let Some(server) = server else {
                    return;
                };
                if self.selected.as_deref() != Some(server.as_str()) {
                    self.select_session(&server, tx);
                }
                if let Err(error) = self.run_remote(&server, &directory, &name, executable, tx)
                    && let Some(pane) = self.file_pane_mut(id)
                {
                    pane.report_error(error);
                }
            }
            PaneOut::RunExternal(command) => {
                let Source::Remote(session) = &pane.source else {
                    return;
                };
                let ssh = crate::terminal::tabs::ssh_command(session, &command);
                files.inbox.spawn("run-external", move || {
                    let result =
                        crate::worker::block_on(crate::external_terminal::launch(external, &ssh));
                    Box::new(move |files: &mut Files, _: &mut Tx| {
                        if let Err(error) = result
                            && let Some(pane) = files.pane_mut(id)
                        {
                            pane.report_error(error);
                        }
                    })
                });
            }
            PaneOut::TerminalHere(command) => {
                let Some(server) = server else {
                    return;
                };
                if self.selected.as_deref() != Some(server.as_str()) {
                    self.select_session(&server, tx);
                }
                self.open_terminal_here(&server, &command, tx);
            }
            PaneOut::Changed(paths) => {
                let Some(server) = server else {
                    return;
                };
                // The same session can back another view with its own tree.
                for connection in self.connections.values_mut() {
                    if let Connection::Connected { files, .. } = connection {
                        for peer in files.panes_mut() {
                            if peer.id != id && peer.server_id.as_deref() == Some(server.as_str()) {
                                peer.refresh_peer(&paths);
                            }
                        }
                    }
                }
            }
            PaneOut::Move(moved) => {
                let blocked = server.as_ref().and_then(|server| {
                    moved.sources.iter().find(|source| {
                        self.edits.rows.iter().any(|row| {
                            row.target.server_id == *server
                                && row.target.remote_path.starts_with(source)
                        })
                    })
                });
                let message = blocked.map(|path| {
                    let name = path
                        .file_name()
                        .unwrap_or(path.as_os_str())
                        .to_string_lossy()
                        .into_owned();
                    format!("Close any edits for “{name}” before moving it.")
                });
                let Some(files) = self.files_mut(owner) else {
                    return;
                };
                match message {
                    Some(message) => {
                        if let Some(pane) = files.pane_mut(id) {
                            pane.report_error(message);
                        }
                    }
                    None => files.move_files(id, moved),
                }
            }
            PaneOut::CopyToOther => {
                let sources = pane.tree.selected_paths().to_vec();
                files.copy_between(id, sources, None);
            }
            PaneOut::CopyFromOther(sources, destination) => {
                if let Some(other) = files.other(id) {
                    files.copy_between(other, sources, Some(destination));
                }
            }
            PaneOut::Enqueue(origin, spec) => files.transfers.enqueue_using(origin, spec, id),
            PaneOut::Notice(text) => files.transfers.finder_notice(text, tx),
            PaneOut::Delete(paths) => {
                let source = pane.source.clone();
                let name = pane.server_name.clone();
                files.transfers.confirm_delete(Deletion {
                    source,
                    server: name,
                    paths,
                    pane: id,
                });
                tx.focus_when_shown("delete-cancel", false);
            }
            PaneOut::Permissions => {
                if files.transfers.has_dialog() || files.transfers.permissions.is_some() {
                    return;
                }
                if let Some(target) = Target::from_pane(pane) {
                    let advanced =
                        dev::file_state().as_deref() == Some("remote:permissions-advanced");
                    let mut dialog = PermissionsDialog::new(target, id);
                    dialog.advanced |= advanced;
                    files.transfers.permissions = Some(dialog);
                    tx.focus_when_shown("permissions-octal", false);
                }
            }
            PaneOut::SwitchPane => {
                if let Some(other) = files.other(id).and_then(|other| files.pane(other)) {
                    tx.focus(other.list_key(), false);
                }
            }
            PaneOut::OpenLeftSource => self.toggle_left_menu(id, tx),
        }
    }

    /// Applies finished Files work in every connection. True when anything
    /// changed.
    pub fn poll_files(&mut self, tx: &mut Tx) -> bool {
        let mut changed = false;
        for connection in self.connections.values_mut() {
            if let Connection::Connected { files, .. } = connection {
                changed |= files.poll(tx);
            }
        }
        self.dispatch_files(tx);
        changed |= self.poll_edits(tx);
        changed
    }

    /// `VELA_DEV_TRANSFER` and the other actions that wait for the first
    /// listing, once per connection.
    pub fn files_dev_tick(&mut self, tx: &mut Tx) {
        for connection in self.connections.values_mut() {
            if let Connection::Connected { files, .. } = connection {
                files.dev_tick(tx);
            }
        }
        self.dispatch_files(tx);
    }
}

impl Files {
    /// Runs the `VELA_DEV_*` file actions when their time comes. Returns
    /// whether the view changed.
    pub fn dev_tick(&mut self, tx: &mut Tx) -> bool {
        if !cfg!(feature = "dev") || self.dev_done {
            return false;
        }
        let before = (
            self.dev_steps.copy,
            self.dev_steps.transfer,
            self.remote.external_hover.is_some(),
        );
        let elapsed = self.created.elapsed();
        let mut pending = false;
        let half = Duration::from_millis(500);
        if !self.dev_steps.copy {
            if elapsed >= half {
                self.dev_steps.copy = true;
                let paths = dev::copy_paths();
                if !paths.is_empty() {
                    self.remote.dev_copy(paths);
                }
                if dev::paste_remote() {
                    self.remote.finder_paste(tx);
                }
                if let Some(state) = dev::file_state()
                    && let Some((side, action)) = state.split_once(':')
                {
                    let pane = if side == "remote" {
                        &mut self.remote
                    } else {
                        &mut self.local
                    };
                    pane.dev_state(action, tx);
                }
            } else {
                pending = true;
                tx.wake_after(half - elapsed);
            }
        }
        if !self.dev_steps.transfer {
            let delay = dev::transfer_delay();
            if elapsed >= delay {
                self.dev_steps.transfer = true;
                if let Some(spec) = dev::transfer() {
                    let target = match spec.direction {
                        vela_core::transfer::Direction::Upload => self.remote.id,
                        _ => self.local.id,
                    };
                    self.transfers.enqueue(spec, target);
                }
            } else {
                pending = true;
                tx.wake_after(delay - elapsed);
            }
        }
        if dev::drop_highlight() {
            let (start, end) = (Duration::from_millis(600), Duration::from_millis(5600));
            if elapsed < start {
                pending = true;
                tx.wake_after(start - elapsed);
            } else if elapsed < end {
                pending = true;
                self.remote.external_hover = Some(None);
                self.remote.external_zone = "list";
                tx.wake_after(end - elapsed);
            } else if self.remote.external_hover == Some(None) {
                self.remote.external_hover = None;
            }
        }
        self.dev_done = !pending;
        before
            != (
                self.dev_steps.copy,
                self.dev_steps.transfer,
                self.remote.external_hover.is_some(),
            )
    }

    /// A move inside one pane through the session's queue.
    pub fn move_files(&mut self, id: u64, moved: super::pane::MoveFiles) {
        let Some(pane) = self.pane_mut(id) else {
            return;
        };
        pane.path_error = None;
        pane.cut_moved(&moved.sources);
        let source = pane.source.clone();
        self.transfers.move_paths(source, moved, id);
    }

    /// An internal file drag dropped on pane `id`'s list: a move inside
    /// the pane, or a copy from the other pane.
    pub fn drop_files(&mut self, id: u64, drag: &super::view::FileDrag) {
        let accepted = drag.pane == id || self.other(id) == Some(drag.pane);
        let Some(pane) = self.pane_mut(id) else {
            return;
        };
        let target = pane.drop_target.take();
        pane.spring = None;
        let Some(target) = target.filter(|_| accepted && !pane.left_waiting) else {
            return;
        };
        if drag.side == super::Side::Remote
            && let Some(source) = self.pane_mut(drag.pane)
        {
            source.cancel_drag_stage(&drag.paths);
        }
        let sources: Vec<PathBuf> = drag.paths.to_vec();
        let folder = target.folder;
        if drag.pane == id {
            if let Some(pane) = self.pane_mut(id) {
                pane.out.push(PaneOut::Move(super::pane::MoveFiles {
                    sources,
                    folder,
                    also_refresh: None,
                }));
            }
        } else {
            self.copy_between(drag.pane, sources, Some(folder));
        }
    }
}

impl Workspace {
    /// The OS clipboard changed: once a lost write is settled, a cut that
    /// another copy replaced stops dimming its rows.
    pub fn clipboard_changed(&mut self, tx: &mut Tx) {
        if !super::finder::unsettled() {
            return;
        }
        super::finder::settled(tx, |s, _| s.ws.finder.borrow_mut().check_cut());
    }

    /// The window closes: staged copies nothing references go, and the
    /// edit cache drops its synced copies.
    pub fn files_quit(&mut self) {
        let clipboard = self.finder.borrow().clipboard_paths();
        self.finder.borrow_mut().quit_cleanup(&clipboard);
        self.edits.shutdown();
    }

    /// Escape outside any field: closes the left source menu.
    pub fn files_escape(&mut self, tx: &mut Tx) -> bool {
        if self.left_menu.is_some() {
            self.close_left_menu(tx);
            return true;
        }
        false
    }
}
