//! The Files view: two panes with a draggable split over the session's
//! transfer queue. GPUI's `Panes` (`file_workspace.rs`) and the modules it
//! uses, ported to Rune.

pub mod drop_target;
pub mod edits;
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
pub mod rename;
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

pub use pane::{Pane, PaneMemory, PaneOut, Slot};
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
    pub remote: Pane,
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
    pub fn new(
        session: Session,
        server_name: &str,
        remote_path: PathBuf,
        memory: PaneMemory,
        inbox: Inbox<Job>,
        finder: finder::SharedFinder,
    ) -> Self {
        let local_path = dev::local_root()
            .or_else(std::env::home_dir)
            .unwrap_or_else(|| "/".into());
        let mut local = Pane::new(
            next_pane_id(),
            Slot::Left,
            Source::Local,
            local_path,
            memory.local,
            inbox.clone(),
            finder.clone(),
        );
        let mut remote = Pane::new(
            next_pane_id(),
            Slot::Right,
            Source::Remote(session.clone()),
            remote_path.clone(),
            memory.remote,
            inbox.clone(),
            finder.clone(),
        );
        remote.server_name = Some(server_name.to_owned());
        local.start(None);
        remote.start(None);
        let mut files = Self {
            local,
            left_server: None,
            remote,
            transfers: Transfers::new(session, inbox.clone()),
            initial_remote_path: remote_path,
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
            Some(&self.remote),
        ]
        .into_iter()
        .flatten()
        .find(|pane| pane.id == id)
    }

    pub fn pane_mut(&mut self, id: u64) -> Option<&mut Pane> {
        if self.local.id == id {
            return Some(&mut self.local);
        }
        if self.remote.id == id {
            return Some(&mut self.remote);
        }
        self.left_server
            .as_mut()
            .map(|(_, pane)| pane)
            .filter(|pane| pane.id == id)
    }

    pub fn panes_mut(&mut self) -> impl Iterator<Item = &mut Pane> {
        [Some(&mut self.local), Some(&mut self.remote)]
            .into_iter()
            .flatten()
            .chain(self.left_server.as_mut().map(|(_, pane)| pane))
    }

    /// The pane on the other side of `id`'s, as it is shown now.
    pub fn other(&self, id: u64) -> Option<u64> {
        let left = self.left().id;
        if id == self.remote.id {
            Some(left)
        } else if id == left {
            Some(self.remote.id)
        } else {
            None
        }
    }

    /// Tells each shown pane whether the other one is remote, for copies
    /// that relay between two servers.
    pub fn wire(&mut self) {
        let left_remote = self.left().is_remote().then_some(self.left().id);
        let remote = self.remote.id;
        self.left_mut().other_remote = Some(remote);
        self.remote.other_remote = left_remote;
        self.local.other_remote = Some(remote);
    }

    /// Shows another server in the left pane, or this computer again.
    pub fn set_left(&mut self, server: Option<(String, String, Session, PathBuf)>, waiting: bool) {
        self.local.left_waiting = waiting;
        if self.left_server.as_ref().map(|(id, _)| id) == server.as_ref().map(|(id, ..)| id) {
            return;
        }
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
            if let Some(left) = pane.spring_tick(tx) {
                tx.wake_after(left);
            }
            if pane.marquee_frame(tx) {
                tx.wake_after(Duration::from_millis(16));
                changed = true;
            }
            if pane
                .expansion
                .as_ref()
                .is_some_and(|expansion| expansion.since.elapsed() < pane::FADE_WINDOW)
            {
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
                    label: format!("{} → {}", from.title(), to.title()),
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
