//! The Files view: two panes with a draggable split over the session's transfer
//! queue.

pub mod desk;
pub mod drop_target;
pub mod edits;
pub mod filter;
pub mod finder;
pub mod layout;
pub mod marquee;
pub mod menu;
pub mod metadata;
pub mod move_paths;
pub mod native_drag;
pub mod pane;
pub mod path_completion;
pub mod permissions;
pub mod places;
pub mod queue;
pub mod rename;
pub mod share;
pub mod source;
pub mod staging;
pub mod transfers;
pub mod tree;
pub mod view;
pub mod workspace;

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use rune::Tx;
use vela_core::{Session, transfer::Direction};

pub use pane::{ExpansionMemory, Pane, PaneMemory, PaneOut, Slot};
pub use source::{Side, Source};
use transfers::{TransferOrigin, Transfers};

use crate::{dev, worker::Inbox};

pub type SharedString = Arc<str>;

/// Work coming back from a worker thread, applied on the UI thread.
pub type Job = Box<dyn FnOnce(&mut Files, &mut Tx) + Send>;

static NEXT_PANE: AtomicU64 = AtomicU64::new(1);

pub fn next_pane_id() -> u64 {
    NEXT_PANE.fetch_add(1, Ordering::Relaxed)
}

pub struct Files {
    pub local: Pane,
    /// Another server's files in the left pane, by server id.
    pub left_server: Option<(String, Pane)>,
    /// The server's files. None on the [desk](self::desk), without a connection.
    pub remote: Option<Pane>,
    pub transfers: Transfers,
    pub initial_remote_path: PathBuf,
    pub inbox: Inbox<Job>,
    pub finder: finder::SharedFinder,
    /// The drag of staged files that can leave the window.
    pub native_drag: Option<native_drag::NativeDrag>,
    /// The pane and paths of the drag that stays inside the window.
    pub payload_drag: Option<(u64, Arc<[PathBuf]>)>,
    /// The Files view's width, for the split handle.
    pub width: f32,
    pub created: std::time::Instant,
    /// `VELA_DEV_*` actions already run.
    pub dev_steps: DevSteps,
    pub dev_done: bool,
}

#[derive(Default)]
pub struct DevSteps {
    pub copy: bool,
    pub transfer: bool,
}

impl Files {
    /// This computer's files alone, in `folder` or the usual one.
    pub fn new(
        folder: Option<PathBuf>,
        memory: ExpansionMemory,
        inbox: Inbox<Job>,
        finder: finder::SharedFinder,
    ) -> Self {
        let local_path = folder
            .or_else(dev::local_root)
            .or_else(std::env::home_dir)
            .unwrap_or_else(|| "/".into());
        let mut local = Pane::new(
            next_pane_id(),
            Slot::Left,
            Source::Local,
            local_path,
            memory,
            inbox.clone(),
            finder.clone(),
        );
        local.start(None);
        let mut files = Self {
            local,
            left_server: None,
            remote: None,
            transfers: Transfers::new(inbox.clone()),
            initial_remote_path: PathBuf::new(),
            inbox,
            finder,
            native_drag: None,
            payload_drag: None,
            width: 0.,
            created: std::time::Instant::now(),
            dev_steps: DevSteps::default(),
            dev_done: false,
        };
        files.wire();
        files
    }

    /// Opens the server `id`'s files beside the left pane, which stays as it is.
    pub fn attach(
        &mut self,
        id: &str,
        name: &str,
        session: Session,
        path: PathBuf,
        memory: ExpansionMemory,
    ) {
        let mut remote = Pane::new(
            next_pane_id(),
            Slot::Right,
            Source::Remote(session),
            path.clone(),
            memory,
            self.inbox.clone(),
            self.finder.clone(),
        );
        remote.server_name = Some(name.to_owned());
        remote.server_id = Some(id.to_owned());
        remote.start(None);
        self.remote = Some(remote);
        self.initial_remote_path = path;
        self.created = std::time::Instant::now();
        self.dev_steps = DevSteps::default();
        self.dev_done = false;
        self.wire();
    }

    /// The connection ended: only the left pane stays, with what it was doing.
    pub fn detach(&mut self) {
        let Some(remote) = self.remote.take() else {
            return;
        };
        self.native_drag = None;
        if self
            .payload_drag
            .as_ref()
            .is_none_or(|(id, _)| *id == remote.id)
        {
            self.payload_drag = None;
            self.end_drag();
        }
        self.transfers.forget_pane(remote.id);
        // The server it waited for was this connection's choice.
        self.local.left_waiting = false;
        self.wire();
    }

    pub fn left(&self) -> &Pane {
        self.left_server
            .as_ref()
            .map_or(&self.local, |(_, pane)| pane)
    }

    pub fn left_mut(&mut self) -> &mut Pane {
        match &mut self.left_server {
            Some((_, pane)) => pane,
            None => &mut self.local,
        }
    }

    pub fn pane(&self, id: u64) -> Option<&Pane> {
        [
            Some(&self.local),
            self.left_server.as_ref().map(|(_, pane)| pane),
            self.remote.as_ref(),
        ]
        .into_iter()
        .flatten()
        .find(|pane| pane.id == id)
    }

    pub fn pane_mut(&mut self, id: u64) -> Option<&mut Pane> {
        self.panes_mut().find(|pane| pane.id == id)
    }

    pub fn panes(&self) -> impl Iterator<Item = &Pane> {
        std::iter::once(self.left()).chain(&self.remote)
    }

    pub fn panes_mut(&mut self) -> impl Iterator<Item = &mut Pane> {
        std::iter::once(&mut self.local)
            .chain(&mut self.remote)
            .chain(self.left_server.as_mut().map(|(_, pane)| pane))
    }

    /// The pane on the other side of `id`'s, as it is shown now. There is none
    /// without a connection.
    pub fn other(&self, id: u64) -> Option<u64> {
        let left = self.left().id;
        let remote = self.remote.as_ref()?.id;
        if id == remote {
            Some(left)
        } else if id == left {
            Some(remote)
        } else {
            None
        }
    }

    /// Tells each shown pane whether the other one is remote, for copies
    /// that relay between two servers.
    pub fn wire(&mut self) {
        let left_remote = self.left().is_remote().then_some(self.left().id);
        let remote = self.remote.as_ref().map(|pane| pane.id);
        for pane in self.panes_mut() {
            pane.other_remote = if pane.left { remote } else { left_remote };
            pane.alone = remote.is_none();
        }
    }

    /// Shows another server in the left pane, or this computer again.
    pub fn set_left(&mut self, server: Option<(String, String, Session, PathBuf)>, waiting: bool) {
        self.local.left_waiting = waiting;
        if self.left_server.as_ref().map(|(id, _)| id) == server.as_ref().map(|(id, ..)| id) {
            return;
        }
        let width = self.left().width;
        self.left_server = server.map(|(id, name, session, path)| {
            let mut pane = Pane::new(
                next_pane_id(),
                Slot::Left,
                Source::Remote(session),
                path,
                Default::default(),
                self.inbox.clone(),
                self.finder.clone(),
            );
            pane.server_name = Some(name);
            pane.server_id = Some(id.clone());
            pane.width = width;
            pane.start(None);
            (id, pane)
        });
        self.wire();
    }

    /// Applies finished work. Returns whether anything changed.
    pub fn poll(&mut self, tx: &mut Tx) -> bool {
        let jobs = self.inbox.take();
        let mut changed = !jobs.is_empty();
        for job in jobs {
            job(self, tx);
        }
        changed |= self.transfers.tick();
        if let Some(dialog) = self.transfers.permissions.as_mut() {
            changed |= dialog.tick(tx);
        }
        changed |= self.dev_tick(tx);
        if self.native_drag_frame(tx) {
            tx.wake_after(Duration::from_millis(16));
            changed = true;
        }
        for pane in self.panes_mut() {
            let waiting = pane.spring.is_some();
            if let Some(left) = pane.spring_tick(tx) {
                tx.wake_after(left);
            }
            // The folder may have sprung open.
            changed |= waiting && pane.spring.is_none();
            if pane.marquee_frame(tx) {
                tx.wake_after(Duration::from_millis(16));
                changed = true;
            }
            pane.update_drop_decoration();
            pane.preview_marquee();
        }
        changed
    }

    /// How a copy from `from` into `to` travels.
    pub fn route(from: &Pane, to: &Pane) -> (TransferOrigin, Direction) {
        match (&from.source, &to.source) {
            (Source::Local, Source::Remote(session)) => {
                (TransferOrigin::Session(session.clone()), Direction::Upload)
            }
            (Source::Remote(session), Source::Local) => (
                TransferOrigin::Session(session.clone()),
                Direction::Download,
            ),
            (Source::Remote(from_session), Source::Remote(to_session)) => (
                TransferOrigin::Relay {
                    source: from_session.clone(),
                    destination: to_session.clone(),
                },
                Direction::Relay,
            ),
            (Source::Local, Source::Local) => unreachable!("the right pane is always remote"),
        }
    }

    /// Copies `sources` from pane `from` into `destination` in the other pane.
    pub fn copy_between(&mut self, from: u64, sources: Vec<PathBuf>, destination: Option<PathBuf>) {
        let Some(to) = self.other(from) else {
            return;
        };
        let (Some(source), Some(target)) = (self.pane(from), self.pane(to)) else {
            return;
        };
        if target.left_waiting || sources.is_empty() {
            return;
        }
        let (origin, direction) = Self::route(source, target);
        let destination = destination.unwrap_or_else(|| target.root().to_owned());
        self.transfers.enqueue_using(
            origin,
            vela_core::transfer::Spec {
                direction,
                sources,
                destination,
            },
            to,
        );
    }
}
