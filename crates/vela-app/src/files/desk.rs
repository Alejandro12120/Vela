//! The files of a server that isn't connected: this computer's, alone. They are
//! one [`Files`] without a server, the desk, which every such server shows. A
//! connection takes the whole of it and gives it back when it ends, so the left
//! pane never notices either: it keeps its folder, selection, scroll and what it
//! was doing. A server that connects while another is on screen starts its own.

use std::path::PathBuf;

use vela_core::Session;

use super::{Files, Pane};
use crate::workspace::{Connection, Workspace};

/// Stands for a server's id where an owner of files is named.
pub const DESK: &str = "//desk";

impl Workspace {
    /// Whose files the page shows.
    pub fn page_owner(&self) -> Option<&str> {
        let server = self.selected_server()?;
        match self.connections.get(&server.id) {
            Some(Connection::Connected { .. }) => Some(&server.id),
            _ => self.desk.is_some().then_some(DESK),
        }
    }

    /// The files of the page and their owner.
    pub fn page_files(&self) -> Option<(&str, &Files)> {
        let owner = self.page_owner()?;
        self.files_of(owner).map(|files| (owner, files))
    }

    pub fn page_files_mut(&mut self) -> Option<&mut Files> {
        let owner = self.page_owner()?.to_owned();
        self.files_mut(&owner)
    }

    fn files_of(&self, owner: &str) -> Option<&Files> {
        match self.connections.get(owner) {
            Some(Connection::Connected { files, .. }) => Some(files),
            _ => self.desk.as_deref().filter(|_| owner == DESK),
        }
    }

    pub fn files_mut(&mut self, owner: &str) -> Option<&mut Files> {
        match self.connections.get_mut(owner) {
            Some(Connection::Connected { files, .. }) => Some(files),
            _ => self.desk.as_deref_mut().filter(|_| owner == DESK),
        }
    }

    /// Every connection's files and the desk, with their owners.
    pub fn all_files(&self) -> impl Iterator<Item = (&str, &Files)> {
        self.connections
            .iter()
            .filter_map(|(id, connection)| match connection {
                Connection::Connected { files, .. } => Some((id.as_str(), &**files)),
                _ => None,
            })
            .chain(self.desk.as_deref().map(|files| (DESK, files)))
    }

    pub fn all_files_mut(&mut self) -> impl Iterator<Item = (&str, &mut Files)> {
        self.connections
            .iter_mut()
            .filter_map(|(id, connection)| match connection {
                Connection::Connected { files, .. } => Some((id.as_str(), &mut **files)),
                _ => None,
            })
            .chain(self.desk.as_deref_mut().map(|files| (DESK, files)))
    }

    /// Makes the desk once a server that isn't connected is on screen, in
    /// `folder` or the usual one. True when it did.
    pub fn ensure_desk(&mut self, folder: Option<PathBuf>) -> bool {
        let wanted = !self.quitting
            && self.selected_server().is_some_and(|server| {
                !matches!(
                    self.connections.get(&server.id),
                    Some(Connection::Connected { .. })
                )
            });
        if !wanted || self.desk.is_some() {
            return false;
        }
        let mut files = Files::new(
            folder,
            Default::default(),
            self.inbox.sibling(),
            self.finder.clone(),
        );
        files.transfers.attach(DESK, self.queue.inbox.clone());
        self.lay_out_new(&mut files);
        self.desk = Some(Box::new(files));
        true
    }

    /// The files of the new connection `id`: the desk's if the user is looking
    /// at them, which keeps the left pane as it is.
    pub fn new_files(
        &mut self,
        id: &str,
        name: &str,
        session: Session,
        path: PathBuf,
    ) -> Box<Files> {
        self.queue_connected(id);
        let memory = self.pane_memory.entry(id.to_owned()).or_default().clone();
        let shown = self.selected.as_deref() == Some(id);
        let desk = self.desk.take_if(|_| shown);
        let mut files = match desk {
            Some(mut files) => {
                files.local.adopt_memory(memory.local);
                match files.left_server.as_ref().map(|(left, _)| left.clone()) {
                    Some(left) => self.left_sources.insert(id.to_owned(), left),
                    None => self.left_sources.remove(id),
                };
                if self.left_menu.as_deref() == Some(DESK) {
                    self.left_menu = Some(id.to_owned());
                }
                files
            }
            None => Box::new(Files::new(
                None,
                memory.local,
                self.inbox.sibling(),
                self.finder.clone(),
            )),
        };
        files.transfers.attach(id, self.queue.inbox.clone());
        files.attach(id, name, session, path, memory.remote);
        self.lay_out_new(&mut files);
        files
    }

    /// The connection `id` ended: its cut, its left-pane uses and its picker.
    /// Its left pane becomes the desk's, unless another one is on screen.
    pub fn files_disconnected(&mut self, id: &str, session: &Session) {
        self.finder.borrow_mut().forget_session(session);
        self.queue_disconnected(id);
        let files = match self.connections.remove(id) {
            Some(Connection::Connected { files, .. }) => Some(files),
            _ => None,
        };
        if self.left_menu.as_deref() == Some(id) {
            self.left_menu = None;
        }
        if let Some(mut files) = files
            && (self.selected.as_deref() == Some(id) || self.desk.is_none())
        {
            files.detach();
            files.transfers.attach(DESK, self.queue.inbox.clone());
            self.desk = Some(files);
        }
        self.update_left_dependents(id, false);
    }

    /// Shows the open server `source` on the desk, or this computer again.
    pub fn set_desk_left(&mut self, source: Option<&str>) {
        let source = source.and_then(|id| self.left_session(id));
        let sort = self.files_layout.pane(true).sort;
        if let Some(files) = self.desk.as_deref_mut() {
            files.set_left(source, false);
            files.left_mut().tree.set_sort(sort);
        }
    }

    /// The user is doing something in the page's left pane, so a connection that
    /// opens leaves the focus there.
    pub fn in_left_pane(&self) -> bool {
        self.left_menu.is_some()
            || self.page_files().is_some_and(|(_, files)| {
                let pane = files.left();
                pane.active
                    || pane.menu.is_some()
                    || pane.rename.is_some()
                    || files.transfers.has_dialog()
            })
    }

    /// The server `pane` shows on the desk, for what it prepares to copy.
    pub fn desk_session(&self) -> Option<&Session> {
        let pane: &Pane = self.desk.as_deref()?.left();
        match &pane.source {
            super::Source::Remote(session) => Some(session),
            super::Source::Local => None,
        }
    }
}

#[cfg(all(test, unix))]
#[path = "desk_tests.rs"]
mod tests;
