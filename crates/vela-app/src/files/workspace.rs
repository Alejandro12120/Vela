//! The workspace's side of the Files view: finding panes, the shared column
//! layout, the left pane's source picker and what panes ask of the rest of the
//! app.

use std::{path::PathBuf, time::Duration};

use rune::Tx;
use vela_core::{
    Session,
    config::Server,
    settings::{FileSort, SortColumn},
    text::visible,
};

use super::{
    Files, Pane, PaneOut, Source,
    desk::DESK,
    menu::Action,
    permissions::{PermissionsDialog, Target},
    places::{Choice, Picker},
    transfers::{Deletion, TransferOrigin},
};
use crate::{
    dev,
    workspace::{Connection, Workspace},
};

impl Workspace {
    /// The server whose Files view holds pane `id`, or [`DESK`].
    pub fn pane_owner(&self, id: u64) -> Option<String> {
        self.all_files()
            .find(|(_, files)| files.pane(id).is_some())
            .map(|(owner, _)| owner.to_owned())
    }

    pub fn files_for_pane(&mut self, id: u64) -> Option<&mut Files> {
        self.all_files_mut()
            .map(|(_, files)| files)
            .find(|files| files.pane(id).is_some())
    }

    pub fn file_pane(&self, id: u64) -> Option<&Pane> {
        self.all_files().find_map(|(_, files)| files.pane(id))
    }

    pub fn is_own_drag(&self, id: u64, paths: &[PathBuf]) -> bool {
        self.all_files()
            .any(|(_, files)| files.pane(id).is_some() && files.is_own_drag(paths))
    }

    /// The window lost the focus. With focus following the pointer, that is
    /// how a payload drag hears that it left the window, before Rune cancels it.
    pub fn files_blurred(&mut self) {
        for (_, files) in self.all_files() {
            if let Some((id, paths)) = &files.payload_drag
                && let Some(pane) = files.pane(*id)
            {
                pane.drag_left_window(paths);
            }
        }
    }

    pub fn file_pane_mut(&mut self, id: u64) -> Option<&mut Pane> {
        self.files_for_pane(id)?.pane_mut(id)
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
        let layout = &self.files_layout;
        let sorts = [layout.pane(false).sort, layout.pane(true).sort];
        for (_, files) in self.all_files_mut() {
            sort_panes(files, sorts);
        }
    }

    /// Sorts new panes as the others of their side and gives them the width
    /// they are about to have: the toolbar and the columns depend on it, and it
    /// is measured only after the first frame.
    pub fn lay_out_new(&self, files: &mut Files) {
        let layout = &self.files_layout;
        sort_panes(files, [layout.pane(false).sort, layout.pane(true).sort]);
        let sidebar = if self.sidebar_visible {
            crate::sidebar::WIDTH
        } else {
            0.
        };
        let width = (self.environment.get().width - sidebar).max(0.);
        let left = width * layout.settings.effective_ratio(width);
        for pane in files.panes_mut().filter(|pane| pane.width == 0.) {
            pane.width = if pane.left { left } else { width - left };
        }
    }

    /// Saves `[files]` once a drag or a sort committed a change.
    pub fn save_files_layout(&mut self, _: &mut Tx) {
        if self.files_layout.commit == self.files_saved {
            return;
        }
        self.files_saved = self.files_layout.commit;
        self.settings.files = self.files_layout.settings;
        self.save_settings(self.settings.clone());
    }

    // ----- The left pane's source -----

    /// What the left pane of `owner` shows, when it is not this computer.
    fn left_source(&self, owner: &str) -> Option<&String> {
        if owner == DESK {
            let (id, _) = self.desk.as_ref()?.left_server.as_ref()?;
            return Some(id);
        }
        self.left_sources.get(owner)
    }

    /// The servers `owner`'s left pane can show: any other one or, on the desk,
    /// those that are open, as choosing there never connects.
    fn left_servers(&self, owner: &str) -> impl Iterator<Item = &Server> {
        self.servers.iter().filter(move |server| {
            server.id != owner
                && (owner != DESK
                    || matches!(
                        self.connections.get(&server.id),
                        Some(Connection::Connected { .. })
                    ))
        })
    }

    /// The left pane's picker for the connection `owner`, or for the desk.
    pub fn left_picker(&self, owner: &str) -> Picker {
        let selected = self.left_source(owner);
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
            std::iter::once(Choice::local())
                .chain(self.left_servers(owner).map(Choice::server))
                .collect()
        });
        Picker {
            icon: server.map_or(&crate::icons::svg::LAPTOP, |server| {
                crate::server_icons::glyph(server.icon.as_deref())
            }),
            enabled: owner != DESK
                || selected.is_some()
                || self.left_servers(owner).next().is_some(),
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
        if !self.left_picker(&owner).enabled {
            return;
        }
        let selected = self.left_source(&owner);
        let current = self
            .left_servers(&owner)
            .position(|server| Some(&server.id) == selected)
            .map_or(0, |index| index + 1);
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
        if owner == DESK {
            self.set_desk_left(source.as_deref());
            return;
        }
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
        let source = choice.and_then(|id| self.left_session(id));
        let sort = self.files_layout.pane(true).sort;
        if let Some(files) = self.files_mut(owner) {
            files.set_left(source, waiting);
            files.left_mut().tree.set_sort(sort);
        }
    }

    /// What a left pane needs to show the open server `id`.
    pub fn left_session(&self, id: &str) -> Option<(String, String, Session, PathBuf)> {
        let server = self.servers.iter().find(|server| server.id == id)?;
        let Connection::Connected { session, files, .. } = self.connections.get(id)? else {
            return None;
        };
        Some((
            server.id.clone(),
            server.display_name().to_owned(),
            session.clone(),
            files.initial_remote_path.clone(),
        ))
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
        if !connected && self.left_source(DESK).is_some_and(|source| source == id) {
            self.set_desk_left(None);
        }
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

    /// Ends the renames in the page's panes, as leaving their field does.
    pub fn commit_renames(&mut self, tx: &mut Tx) {
        if let Some(files) = self.page_files_mut() {
            files.panes_mut().for_each(|pane| pane.commit_rename(tx));
        }
        self.dispatch_files(tx);
    }

    /// Carries out what panes asked of the workspace since the last call.
    pub fn dispatch_files(&mut self, tx: &mut Tx) {
        loop {
            let mut work = Vec::new();
            for (owner, files) in self.all_files_mut() {
                for pane in files.panes_mut() {
                    if !pane.out.is_empty() {
                        work.push((owner.to_owned(), pane.id, std::mem::take(&mut pane.out)));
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
        let asking = self.shown_question().is_some();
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
            PaneOut::TerminalHere { command, directory } => {
                let Some(server) = server else {
                    return;
                };
                if self.selected.as_deref() != Some(server.as_str()) {
                    self.select_session(&server, tx);
                }
                self.open_terminal_here(&server, &command, &directory, tx);
            }
            PaneOut::Changed(paths) => {
                // Other panes show the same server, or this computer, in trees
                // of their own.
                for (_, files) in self.all_files_mut() {
                    for peer in files.panes_mut() {
                        if peer.id != id && peer.server_id == server {
                            peer.refresh_peer(&paths);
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
                        .to_string_lossy();
                    let name = visible(&name);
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
                tx.focus_when_shown("cancel-delete", false);
            }
            PaneOut::Permissions => {
                if asking || files.transfers.has_dialog() {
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
            PaneOut::OpenSource => self.toggle_source_menu(id, tx),
        }
    }

    /// Applies finished Files work in every connection and on the desk. True
    /// when anything changed.
    pub fn poll_files(&mut self, tx: &mut Tx) -> bool {
        let mut changed = false;
        for (_, files) in self.all_files_mut() {
            changed |= files.poll(tx);
        }
        self.dispatch_files(tx);
        changed |= self.poll_queue(tx);
        changed |= self.poll_edits(tx);
        changed
    }
}

/// `sorts` are those of the right and the left panes.
fn sort_panes(files: &mut Files, sorts: [FileSort; 2]) {
    for pane in files.panes_mut() {
        let sort = sorts[usize::from(pane.left)];
        if pane.tree.sort != sort {
            pane.tree.set_sort(sort);
            pane.check_copy_selection();
        }
    }
}

impl Files {
    /// Runs the `VELA_DEV_*` file actions when their time comes. Returns
    /// whether the view changed.
    pub fn dev_tick(&mut self, tx: &mut Tx) -> bool {
        // What a run asks for waits for the connection it also asks for.
        if !cfg!(feature = "dev")
            || self.dev_done
            || (self.remote.is_none() && dev::autoconnect().is_some())
        {
            return false;
        }
        let hovered = |files: &Self| {
            files
                .remote
                .as_ref()
                .is_some_and(|pane| pane.external_hover.is_some())
        };
        let before = (self.dev_steps.copy, self.dev_steps.transfer, hovered(self));
        let elapsed = self.created.elapsed();
        let mut pending = false;
        let half = Duration::from_millis(500);
        if !self.dev_steps.copy {
            if elapsed >= half {
                self.dev_steps.copy = true;
                let paths = dev::copy_paths();
                if let Some(remote) = &mut self.remote {
                    if !paths.is_empty() {
                        remote.dev_copy(paths);
                    }
                    if dev::paste_remote() {
                        remote.finder_paste(tx);
                    }
                }
                if let Some(state) = dev::file_state()
                    && let Some((side, action)) = state.split_once(':')
                {
                    let pane = if side == "remote" {
                        self.remote.as_mut()
                    } else {
                        Some(&mut self.local)
                    };
                    if let Some(pane) = pane {
                        pane.dev_state(action, tx);
                    }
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
                if let Some(spec) = dev::transfer()
                    && let Some(remote) = &self.remote
                {
                    let target = match spec.direction {
                        vela_core::transfer::Direction::Upload => remote.id,
                        _ => self.local.id,
                    };
                    if let Source::Remote(session) = &remote.source {
                        let origin = TransferOrigin::Session(session.clone());
                        self.transfers.enqueue_using(origin, spec, target);
                    }
                }
            } else {
                pending = true;
                tx.wake_after(delay - elapsed);
            }
        }
        if dev::drop_highlight()
            && let Some(remote) = &mut self.remote
        {
            let (start, end) = (Duration::from_millis(600), Duration::from_millis(5600));
            if elapsed < start {
                pending = true;
                tx.wake_after(start - elapsed);
            } else if elapsed < end {
                pending = true;
                remote.external_hover = Some(None);
                remote.external_zone = "list";
                tx.wake_after(end - elapsed);
            } else if remote.external_hover == Some(None) {
                remote.external_hover = None;
            }
        }
        self.dev_done = !pending;
        before != (self.dev_steps.copy, self.dev_steps.transfer, hovered(self))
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
                pane.out
                    .push(PaneOut::Move(super::pane::MoveFiles { sources, folder }));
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
}
