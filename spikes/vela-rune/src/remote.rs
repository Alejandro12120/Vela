//! A remote pane over vela-core's desktop `Client`/`Session` (system OpenSSH,
//! SFTP subsystem), plus remote drag-out through a staged local copy.
//!
//! The session lives on one worker thread that blocks on vela-core's futures
//! and reports back through an inbox and the Rune waker. Dragging remote rows
//! out of the window follows Vela's Linux rule: the first drag stages the
//! files under the staging root and offers nothing; once "Ready to drag"
//! shows, the next drag offers the staged copies, copy only.

use std::{
    cell::RefCell,
    future::Future,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::AtomicBool,
        mpsc::{self, Sender},
    },
    task::{Context, Poll, Wake},
    time::{Instant, SystemTime},
};

use rune::{DragItem, Waker};
use vela_core::{Client, Entry, config::Server};

use crate::files::{FilesPane, Side};

/// Drives a future to completion on the current thread.
fn block_on<F: Future>(future: F) -> F::Output {
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = std::task::Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
            return output;
        }
        std::thread::park();
    }
}

pub enum Status {
    Connecting,
    Ready,
    Failed(String),
}

enum Command {
    Stage(Vec<PathBuf>),
}

enum Event {
    Listed {
        root: PathBuf,
        entries: Vec<Entry>,
        elapsed_ms: u128,
    },
    Failed(String),
    Staging(usize),
    Staged {
        remote: Vec<PathBuf>,
        local: Vec<PathBuf>,
    },
    StageFailed(String),
}

pub struct Remote {
    pub name: String,
    pub status: Status,
    pub pane: FilesPane,
    server: Server,
    commands: Option<Sender<Command>>,
    inbox: Arc<Mutex<Vec<Event>>>,
    /// The remote paths whose staging was requested by a drag, so repeated
    /// threshold crossings during one gesture don't queue it again.
    requested: RefCell<Option<Vec<PathBuf>>>,
    staged: Option<(Vec<PathBuf>, Vec<PathBuf>)>,
}

impl Remote {
    /// The saved server named by `VELA_DEV_AUTOCONNECT`, if any.
    pub fn from_dev(config: &Path) -> Option<Self> {
        let name = std::env::var("VELA_DEV_AUTOCONNECT").ok()?;
        let server = match vela_core::config::load(config) {
            Ok(servers) => servers.into_iter().find(|s| s.display_name() == name)?,
            Err(error) => {
                crate::dev::log(format!("Remote: couldn't load servers: {error}"));
                return None;
            }
        };
        Some(Self {
            name,
            status: Status::Connecting,
            pane: FilesPane {
                side: Side::Remote,
                ..FilesPane::default()
            },
            server,
            commands: None,
            inbox: Arc::default(),
            requested: RefCell::new(None),
            staged: None,
        })
    }

    /// A connected-looking remote over a local listing, for headless tests.
    #[cfg(test)]
    pub fn fake(root: &Path) -> Self {
        let entries = vela_core::local::list_dir(root).unwrap();
        Self {
            name: "Fake".into(),
            status: Status::Ready,
            pane: FilesPane::from_entries(root, entries, Side::Remote),
            server: Server {
                id: "fake".into(),
                name: "Fake".into(),
                host: "127.0.0.1".into(),
                port: 22,
                user: "nobody".into(),
                auth: vela_core::Auth::Password,
                initial_remote_path: None,
                pinned: false,
            },
            commands: None,
            inbox: Arc::default(),
            requested: RefCell::new(None),
            staged: None,
        }
    }

    /// Starts the connection worker; Rune wakes on each result.
    pub fn connect(&mut self, config: PathBuf, waker: Waker) {
        let (commands, receiver) = mpsc::channel();
        self.commands = Some(commands);
        let inbox = self.inbox.clone();
        let server = self.server.clone();
        std::thread::Builder::new()
            .name("vela-rune-remote".into())
            .spawn(move || worker(server, config, inbox, waker, receiver))
            .expect("remote worker thread");
    }

    /// Applies worker results; true when anything changed.
    pub fn poll(&mut self) -> bool {
        let events = std::mem::take(&mut *self.inbox.lock().unwrap());
        let changed = !events.is_empty();
        for event in events {
            match event {
                Event::Listed {
                    root,
                    entries,
                    elapsed_ms,
                } => {
                    crate::dev::log(format!(
                        "Remote: listed {} entries in {elapsed_ms} ms",
                        entries.len()
                    ));
                    self.pane = FilesPane::from_entries(&root, entries, Side::Remote);
                    self.status = Status::Ready;
                }
                Event::Failed(error) => {
                    crate::dev::log(format!("Remote: {error}"));
                    self.pane.error = Some(error.clone());
                    self.status = Status::Failed(error);
                }
                Event::Staging(n) => {
                    self.pane.notice = Some(format!("Preparing {n} item{}…", plural(n)));
                }
                Event::Staged { remote, local } => {
                    crate::dev::log(format!("Remote: staged {} paths", local.len()));
                    self.pane.notice = Some("Ready to drag".into());
                    self.staged = Some((remote, local));
                    *self.requested.borrow_mut() = None;
                }
                Event::StageFailed(error) => {
                    crate::dev::log(format!("Remote: staging failed: {error}"));
                    self.pane.notice = Some(error);
                    *self.requested.borrow_mut() = None;
                }
            }
        }
        changed
    }

    /// What dragging remote row `index` out of the window carries: the staged
    /// copies once they're ready, otherwise nothing, after asking the worker
    /// to stage them. Folders aren't staged in the spike.
    pub fn drag_item(&self, index: usize) -> Option<DragItem> {
        let paths: Vec<PathBuf> = self
            .pane
            .drag_rows(index)
            .filter(|row| !row.dir)
            .map(|row| row.path.clone())
            .collect();
        if paths.is_empty() {
            return None;
        }
        if let Some((remote, local)) = &self.staged
            && *remote == paths
            && local.iter().all(|path| path.exists())
        {
            let item = local.iter().fold(DragItem::new(), DragItem::file);
            debug_assert!(!item.allows_move());
            return Some(item);
        }
        let mut requested = self.requested.borrow_mut();
        if requested.as_ref() != Some(&paths)
            && let Some(commands) = &self.commands
        {
            *requested = Some(paths.clone());
            crate::dev::log(format!(
                "Remote: staging {} paths for drag-out",
                paths.len()
            ));
            let _ = commands.send(Command::Stage(paths));
        }
        None
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// Vela's Linux staging root (`$XDG_CACHE_HOME/vela/staging`), under its own
/// `vela-rune` name so the spike never touches Vela's cache.
fn staging_root() -> PathBuf {
    std::env::var_os("VELA_DEV_STAGING_ROOT")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("XDG_CACHE_HOME").map(|d| PathBuf::from(d).join("vela-rune/staging"))
        })
        .or_else(|| {
            std::env::var_os("HOME").map(|d| PathBuf::from(d).join(".cache/vela-rune/staging"))
        })
        .unwrap_or_else(|| std::env::temp_dir().join("vela-rune-staging"))
}

fn worker(
    server: Server,
    config: PathBuf,
    inbox: Arc<Mutex<Vec<Event>>>,
    waker: Waker,
    commands: mpsc::Receiver<Command>,
) {
    let push = |event: Event| {
        inbox.lock().unwrap().push(event);
        waker();
    };
    let client = match std::env::current_exe().and_then(Client::new) {
        Ok(client) => Arc::new(client),
        Err(error) => return push(Event::Failed(format!("Couldn't start SSH: {error}"))),
    };
    {
        // The spike has no prompt UI: refuse every OpenSSH prompt, so an
        // unknown host key or a password server fails instead of hanging.
        let client = client.clone();
        std::thread::spawn(move || {
            while let Some(request) = block_on(client.next_prompt()) {
                crate::dev::log(format!("Remote: refused prompt {:?}", request.kind));
                request.respond(None);
            }
        });
    }
    let mut spec = server.connection_spec();
    // As vela-app's `dev::isolate_known_hosts`: a dev config dir keeps its
    // own known_hosts.
    if std::env::var_os("VELA_CONFIG_DIR").is_some() {
        spec.known_hosts = Some(config.join("known_hosts"));
    }
    let started = Instant::now();
    let session = match block_on(client.connect(spec)) {
        Ok(session) => session,
        Err(error) => return push(Event::Failed(format!("Couldn't connect: {error}"))),
    };
    let root = match server.initial_remote_path.clone() {
        Some(path) => path,
        None => match block_on(session.home_dir()) {
            Ok(path) => path,
            Err(error) => return push(Event::Failed(format!("Couldn't find home: {error}"))),
        },
    };
    match block_on(session.list_dir(root.clone())) {
        Ok(entries) => push(Event::Listed {
            root,
            entries,
            elapsed_ms: started.elapsed().as_millis(),
        }),
        Err(error) => return push(Event::Failed(format!("Couldn't list: {error}"))),
    }
    let staging = staging_root();
    for command in commands {
        match command {
            Command::Stage(paths) => {
                push(Event::Staging(paths.len()));
                let stamp = SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos());
                let dir = staging.join(format!("drag-{stamp}"));
                let result = std::fs::create_dir_all(&dir)
                    .map_err(|error| error.to_string())
                    .and_then(|()| {
                        paths
                            .iter()
                            .map(|remote| {
                                let local = dir.join(remote.file_name().unwrap_or_default());
                                block_on(session.download(
                                    remote.clone(),
                                    local.clone(),
                                    |_| {},
                                    Arc::new(AtomicBool::new(false)),
                                ))
                                .map(|()| local)
                                .map_err(|error| error.to_string())
                            })
                            .collect::<Result<Vec<_>, _>>()
                    });
                match result {
                    Ok(local) => push(Event::Staged {
                        remote: paths,
                        local,
                    }),
                    Err(error) => {
                        let _ = std::fs::remove_dir_all(&dir);
                        push(Event::StageFailed(format!(
                            "Couldn't prepare the drag: {error}"
                        )));
                    }
                }
            }
        }
    }
    let _ = block_on(session.disconnect());
    block_on(client.shutdown());
}
