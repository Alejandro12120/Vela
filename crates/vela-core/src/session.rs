#[cfg(feature = "desktop")]
use std::time::Instant;
use std::{
    collections::{HashMap, VecDeque},
    future::Future,
    io,
    path::PathBuf,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use openssh_sftp_client::{Sftp, SftpOptions};
#[cfg(feature = "desktop")]
use tokio::io::AsyncReadExt;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::{
    runtime::Builder,
    sync::oneshot,
    task::{AbortHandle, JoinSet},
    time::timeout,
};

#[cfg(feature = "desktop")]
use crate::{
    ConnectionSpec, ExecOptions, ExecOutput,
    agent::{self, AgentError, AgentKey},
    askpass, ssh,
};
use crate::{Entry, Error, kex::KexInfo, path::remote, permissions, sftp, transfer};

type Job = Pin<Box<dyn Future<Output = ()> + Send>>;
type Operation = Box<dyn FnOnce(Arc<Sftp>) -> Job + Send>;

/// Cancels one connection attempt, including the `ssh` child it has already started.
#[derive(Clone)]
#[cfg(feature = "desktop")]
pub struct ConnectCancel {
    tx: async_channel::Sender<()>,
    rx: async_channel::Receiver<()>,
}

#[cfg(feature = "desktop")]
impl Default for ConnectCancel {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "desktop")]
impl ConnectCancel {
    pub fn new() -> Self {
        let (tx, rx) = async_channel::bounded(1);
        Self { tx, rx }
    }

    pub fn cancel(&self) {
        self.tx.close();
    }

    pub fn is_cancelled(&self) -> bool {
        self.tx.is_closed()
    }

    pub(crate) fn receiver(&self) -> async_channel::Receiver<()> {
        self.rx.clone()
    }
}

/// Owns the worker used by all sessions opened through this client and its clones.
#[derive(Clone)]
#[cfg(feature = "desktop")]
pub struct Client {
    app: PathBuf,
    jobs: async_channel::Sender<Job>,
    requests: async_channel::Receiver<askpass::Request>,
    send_request: async_channel::Sender<askpass::Request>,
    stopping: async_channel::Receiver<()>,
    worker_done: async_channel::Receiver<()>,
}

#[cfg(feature = "desktop")]
impl Client {
    /// Start the worker. The executable must dispatch its `askpass` subcommand
    /// to [askpass::client_main].
    pub fn new(app: PathBuf) -> io::Result<Self> {
        if !app.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Askpass executable path must be absolute",
            ));
        }
        let (jobs, incoming) = async_channel::bounded(16);
        let (send_request, requests) = async_channel::bounded(16);
        let (keep_open, stopping) = async_channel::bounded(1);
        let (done, worker_done) = async_channel::bounded(1);
        thread::Builder::new().name("vela-network".into()).spawn({
            let stopping = stopping.clone();
            move || {
                worker(incoming, stopping);
                drop((keep_open, done));
            }
        })?;
        Ok(Self {
            app,
            jobs,
            requests,
            send_request,
            stopping,
            worker_done,
        })
    }

    /// Receive the next OpenSSH prompt while a connection is in progress.
    pub async fn next_prompt(&self) -> Option<askpass::Request> {
        self.requests.recv().await.ok()
    }

    /// Stop new jobs, cancel pending connections, and wait for all SSH children.
    pub async fn shutdown(&self) {
        self.jobs.close();
        self.stopping.close();
        self.requests.close();
        while self.requests.try_recv().is_ok() {}
        let _ = self.worker_done.recv().await;
    }

    pub async fn effective_identities(&self, spec: ConnectionSpec) -> Result<Vec<PathBuf>, Error> {
        let (send, reply) = oneshot::channel();
        let stopping = self.stopping.clone();
        self.submit(async move {
            let result = tokio::select! {
                _ = stopping.recv() => Err(Error::Cancelled),
                result = ssh::identities(&spec) => result,
            };
            let _ = send.send(result);
        })
        .await?;
        reply.await.map_err(closed)?
    }

    /// Lists the public keys of the SSH agent at `socket` on the worker, so a
    /// slow Bitwarden unlock prompt never blocks the caller's thread.
    pub async fn list_agent_keys(&self, socket: PathBuf) -> Result<Vec<AgentKey>, AgentError> {
        let (send, reply) = oneshot::channel();
        let stopping = self.stopping.clone();
        self.submit(async move {
            let result = tokio::select! {
                _ = stopping.recv() => Err(AgentError::Unavailable),
                result = agent::list_identities(&socket) => result,
            };
            let _ = send.send(result);
        })
        .await
        .map_err(|_| AgentError::Unavailable)?;
        reply.await.map_err(|_| AgentError::Unavailable)?
    }

    pub async fn connect(&self, spec: ConnectionSpec) -> Result<Session, Error> {
        self.connect_with_timeout(spec, ssh::CONNECT_TIMEOUT).await
    }

    #[doc(hidden)]
    pub async fn connect_with_timeout(
        &self,
        spec: ConnectionSpec,
        readiness_timeout: Duration,
    ) -> Result<Session, Error> {
        self.connect_inner(spec, readiness_timeout, None, None)
            .await
    }

    pub async fn connect_with_cancel(
        &self,
        spec: ConnectionSpec,
        cancel: ConnectCancel,
    ) -> Result<Session, Error> {
        self.connect_with_timeout_and_cancel(spec, ssh::CONNECT_TIMEOUT, cancel)
            .await
    }

    #[doc(hidden)]
    pub async fn connect_with_timeout_and_cancel(
        &self,
        spec: ConnectionSpec,
        readiness_timeout: Duration,
        cancel: ConnectCancel,
    ) -> Result<Session, Error> {
        self.connect_inner(spec, readiness_timeout, Some(cancel), None)
            .await
    }

    /// Connect using an existing private 0700 directory owned by the caller.
    /// Reserve it for this connection and keep it until the client shuts down.
    pub async fn connect_in_control_dir(
        &self,
        spec: ConnectionSpec,
        directory: PathBuf,
        cancel: ConnectCancel,
    ) -> Result<Session, Error> {
        self.connect_inner(spec, ssh::CONNECT_TIMEOUT, Some(cancel), Some(directory))
            .await
    }

    async fn connect_inner(
        &self,
        spec: ConnectionSpec,
        readiness_timeout: Duration,
        cancel: Option<ConnectCancel>,
        directory: Option<PathBuf>,
    ) -> Result<Session, Error> {
        let (send, reply) = oneshot::channel();
        let app = self.app.clone();
        let requests = self.send_request.clone();
        let stopping = self.stopping.clone();
        let cancel = cancel.map(|cancel| cancel.receiver());
        self.submit(async move {
            // A connection without an explicit handle keeps its receiver open
            // until the end of the job, so only `stopping` can interrupt it.
            let (keep_open, unused_cancel) = async_channel::bounded(1);
            let cancel = cancel.unwrap_or(unused_cancel);
            let result = connect(
                spec,
                app,
                requests,
                readiness_timeout,
                &stopping,
                &cancel,
                directory,
            )
            .await;
            drop(keep_open);
            match result {
                Ok((master, channel, process)) => {
                    let (send_command, commands) = async_channel::bounded(16);
                    let terminal = Arc::new((master.spec.clone(), master.control_dir.clone()));
                    #[cfg(unix)]
                    let master_pid = master.pid();
                    #[cfg(windows)]
                    let master_pid = None;
                    let processes = [master_pid, process.child.id()]
                        .into_iter()
                        .flatten()
                        .collect();
                    let _ = send.send(Ok(Session {
                        commands: send_command,
                        terminal: Some(terminal),
                        processes,
                        kex: master.kex.clone().map(Arc::new),
                        #[cfg(windows)]
                        askpass: Some(master.askpass.channels()),
                    }));
                    serve(channel, commands, stopping, Some((master, process))).await;
                }
                Err(err) => {
                    let _ = send.send(Err(err));
                }
            }
        })
        .await?;
        reply.await.map_err(closed)?
    }

    async fn submit(&self, job: impl Future<Output = ()> + Send + 'static) -> Result<(), Error> {
        self.jobs.send(Box::pin(job)).await.map_err(closed)
    }
}

fn closed<T>(_: T) -> Error {
    io::Error::new(
        io::ErrorKind::BrokenPipe,
        "The Vela SSH worker or session has stopped",
    )
    .into()
}

/// Collects at most `max` bytes and drains the rest until EOF, so the child
/// process never blocks and memory stays bounded.
#[cfg(feature = "desktop")]
async fn read_capped<R: AsyncRead + Unpin>(reader: &mut R, max: usize) -> (Vec<u8>, bool) {
    let mut bytes = Vec::new();
    let mut chunk = vec![0; 8192];
    let mut truncated = false;
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => break,
            Ok(len) => {
                if bytes.len().saturating_add(len) > max {
                    let room = max.saturating_sub(bytes.len());
                    bytes.extend_from_slice(&chunk[..room]);
                    truncated = true;
                } else {
                    bytes.extend_from_slice(&chunk[..len]);
                }
            }
            Err(_) => {
                truncated = true;
                break;
            }
        }
    }
    (bytes, truncated)
}

/// Keeps the control directory's internal path from reaching the agent.
#[cfg(feature = "desktop")]
fn sanitize_stderr(stderr: &str, control_dir: &std::path::Path) -> String {
    let directory = control_dir.to_string_lossy();
    if directory.is_empty() {
        return stderr.to_owned();
    }
    stderr.replace(directory.as_ref(), "<control-dir>")
}

#[cfg(all(test, feature = "desktop"))]
mod exec_tests {
    use super::*;

    #[tokio::test]
    async fn capped_reader_drains_without_accumulating() {
        let long = vec![7u8; 30_000];
        for (bytes, kept, truncated) in
            [(&long[..], &long[..100], true), (b"hello", b"hello", false)]
        {
            let mut reader = bytes;
            let read = read_capped(&mut reader, 100).await;
            assert_eq!(read, (kept.to_vec(), truncated));
            assert!(reader.is_empty(), "the rest was not drained");
        }
    }

    #[test]
    fn stderr_hides_the_control_directory() {
        let text = "Control socket connect(/tmp/vela-1000/abc): failure";
        assert_eq!(
            sanitize_stderr(text, std::path::Path::new("/tmp/vela-1000")),
            "Control socket connect(<control-dir>/abc): failure"
        );
    }
}

fn worker(jobs: async_channel::Receiver<Job>, stopping: async_channel::Receiver<()>) {
    let Ok(runtime) = Builder::new_current_thread().enable_all().build() else {
        return;
    };
    runtime.block_on(async {
        let mut tasks = JoinSet::new();
        loop {
            tokio::select! {
                biased;
                _ = stopping.recv() => {
                    while jobs.try_recv().is_ok() {}
                    break;
                }
                _ = tasks.join_next(), if !tasks.is_empty() => {}
                job = jobs.recv() => match job {
                    Ok(job) => { tasks.spawn(job); }
                    Err(_) => break,
                },
            }
        }
        while tasks.join_next().await.is_some() {}
    });
}

#[cfg(feature = "desktop")]
async fn connect(
    spec: ConnectionSpec,
    app: PathBuf,
    requests: async_channel::Sender<askpass::Request>,
    readiness_timeout: Duration,
    stopping: &async_channel::Receiver<()>,
    cancel: &async_channel::Receiver<()>,
    directory: Option<PathBuf>,
) -> Result<(ssh::Master, Sftp, ssh::Process), Error> {
    if cancel.is_closed() {
        return Err(Error::Cancelled);
    }
    let server = askpass::Server::start(
        app,
        requests,
        spec.destination(),
        directory,
        (&spec.auth).into(),
    )?;
    let mut master =
        ssh::Master::connect(spec, server, readiness_timeout, stopping, cancel).await?;
    let channel = tokio::select! {
        biased;
        _ = stopping.recv() => Err(Error::Cancelled),
        _ = cancel.recv() => Err(Error::Cancelled),
        result = sftp::open(&mut master) => result,
    };
    match channel {
        Ok((channel, process)) => Ok((master, channel, process)),
        Err(err) => {
            let _ = master.disconnect().await;
            Err(err)
        }
    }
}

enum Command {
    Operation(Operation, Option<Arc<AtomicBool>>),
    Transfer(transfer::Work),
    Disconnect(oneshot::Sender<Result<(), Error>>),
}

async fn serve(
    sftp: Sftp,
    commands: async_channel::Receiver<Command>,
    stopping: async_channel::Receiver<()>,
    #[cfg(feature = "desktop")] mut transport: Option<(ssh::Master, ssh::Process)>,
) {
    let sftp = Arc::new(sftp);
    let mut tasks = JoinSet::new();
    let mut active = HashMap::<_, (AbortHandle, Option<Arc<AtomicBool>>)>::new();
    let mut transfers = VecDeque::<transfer::Work>::new();
    let mut transfer_active = None::<(tokio::task::Id, transfer::Cancel)>;
    let disconnect = loop {
        if transfer_active.is_none()
            && let Some(work) = transfers.pop_front()
        {
            let cancel = work.cancel.clone();
            let channel = sftp.clone();
            let task = tasks.spawn(async move { work.run(&channel).await });
            transfer_active = Some((task.id(), cancel));
        }
        tokio::select! {
            _ = stopping.recv() => break None,
            _ = transport_closed(
                #[cfg(feature = "desktop")]
                &mut transport,
            ) => break None,
            result = commands.recv() => match result {
                Ok(Command::Operation(operation, cancel)) => {
                    let task = tasks.spawn(operation(sftp.clone()));
                    active.insert(task.id(), (task, cancel));
                }
                Ok(Command::Transfer(work)) => transfers.push_back(work),
                Ok(Command::Disconnect(reply)) => break Some(reply),
                Err(_) => break None,
            },
            Some(result) = tasks.join_next_with_id(), if !tasks.is_empty() => {
                let id = result.map_or_else(|err| err.id(), |(id, ())| id);
                active.remove(&id);
                if transfer_active.as_ref().is_some_and(|(running, _)| *running == id) {
                    transfer_active = None;
                }
            }
        }
    };
    commands.close();
    while let Ok(command) = commands.try_recv() {
        if let Command::Transfer(work) = command {
            transfers.push_back(work);
        }
    }
    for work in transfers {
        work.cancel_queued();
    }
    if let Some((_, cancel)) = transfer_active {
        cancel.cancel();
    }
    for (task, cancel) in active.values() {
        if let Some(cancel) = cancel {
            cancel.store(true, Ordering::Relaxed);
        } else {
            task.abort();
        }
    }
    // Let transfers remove partial downloads. A stalled peer must not hang shutdown.
    if timeout(Duration::from_secs(2), async {
        while tasks.join_next().await.is_some() {}
    })
    .await
    .is_err()
    {
        tasks.shutdown().await;
    }
    let sftp = Arc::into_inner(sftp);
    #[cfg(feature = "desktop")]
    let result = if let Some((mut master, process)) = transport {
        let close_sftp = sftp::close(sftp, process).await;
        let close_master = master.disconnect().await;
        close_sftp.and(close_master)
    } else {
        sftp::close_stream(sftp).await;
        Ok(())
    };
    #[cfg(not(feature = "desktop"))]
    let result = {
        sftp::close_stream(sftp).await;
        Ok(())
    };
    if let Some(reply) = disconnect {
        let _ = reply.send(result.map_err(Error::Io));
    }
}

async fn transport_closed(
    #[cfg(feature = "desktop")] transport: &mut Option<(ssh::Master, ssh::Process)>,
) {
    #[cfg(feature = "desktop")]
    if let Some((_, process)) = transport {
        let _ = process.child.wait().await;
        return;
    }
    std::future::pending::<()>().await;
}

/// An active SFTP channel. Dropping the last handle disconnects.
#[derive(Clone)]
pub struct Session {
    commands: async_channel::Sender<Command>,
    /// Connection spec and the directory that holds the master's control socket.
    #[cfg(feature = "desktop")]
    terminal: Option<Arc<(ConnectionSpec, PathBuf)>>,
    /// The long-lived `ssh` processes of this connection: the master and the
    /// SFTP channel, or the SFTP channel's own connection on Windows.
    #[cfg(feature = "desktop")]
    processes: Arc<[u32]>,
    /// Askpass variables for each terminal's own `ssh.exe`.
    #[cfg(all(feature = "desktop", windows))]
    askpass: Option<Arc<askpass::Channels>>,
    /// Algorithms negotiated when the connection was established.
    kex: Option<Arc<KexInfo>>,
}

impl Session {
    /// Open an already-established SFTP subsystem on a dedicated Tokio worker.
    ///
    /// The caller handles SSH authentication and host-key verification, supplies
    /// the negotiated algorithms if known, and owns the underlying connection.
    /// Disconnecting or dropping the last session closes SFTP and drops the
    /// streams; it does not disconnect the caller's SSH connection. Any runtime
    /// driving the supplied streams must remain alive while the session is used.
    pub async fn from_stream<R, W>(
        reader: R,
        writer: W,
        kex: Option<KexInfo>,
    ) -> Result<Self, Error>
    where
        R: AsyncRead + Send + Unpin + 'static,
        W: AsyncWrite + Send + Unpin + 'static,
    {
        let (jobs, incoming) = async_channel::bounded::<Job>(1);
        let (keep_open, stopping) = async_channel::bounded(1);
        thread::Builder::new()
            .name("vela-network".into())
            .spawn(move || {
                worker(incoming, stopping);
                drop(keep_open);
            })?;
        let (mut send, reply) = oneshot::channel();
        jobs.send(Box::pin(async move {
            let opened = tokio::select! {
                _ = send.closed() => return,
                result = Sftp::new(
                    writer,
                    reader,
                    SftpOptions::default().flush_interval(Duration::ZERO),
                ) => result,
            };
            match opened {
                Ok(sftp) => {
                    let (commands, incoming) = async_channel::bounded(16);
                    let (keep_open, stopping) = async_channel::bounded(1);
                    let _ = send.send(Ok(Self {
                        commands,
                        #[cfg(feature = "desktop")]
                        terminal: None,
                        #[cfg(feature = "desktop")]
                        processes: Arc::from([]),
                        #[cfg(all(feature = "desktop", windows))]
                        askpass: None,
                        kex: kex.map(Arc::new),
                    }));
                    serve(
                        sftp,
                        incoming,
                        stopping,
                        #[cfg(feature = "desktop")]
                        None,
                    )
                    .await;
                    drop(keep_open);
                }
                Err(error) => {
                    let _ = send.send(Err(error.into()));
                }
            }
        }))
        .await
        .map_err(closed)?;
        drop(jobs);
        reply.await.map_err(closed)?
    }

    /// The negotiated key exchange, host key and ciphers. `None` when the
    /// transport did not report them, never a guess.
    pub fn kex(&self) -> Option<&KexInfo> {
        self.kex.as_deref()
    }

    /// Whether the worker has stopped accepting commands for this session.
    pub fn is_closed(&self) -> bool {
        self.commands.is_closed()
    }

    pub async fn closed(&self) {
        self.commands.closed().await;
    }

    /// An `ssh` command that opens a terminal on this session's master
    /// connection, without authenticating again. On Windows it opens its own
    /// connection and answers prompts through this session's askpass server.
    ///
    /// # Panics
    /// Panics for a session created with [`Self::from_stream`].
    #[cfg(feature = "desktop")]
    pub fn terminal_command(&self, remote_command: &str) -> ssh::TerminalCommand {
        let terminal = self
            .terminal
            .as_ref()
            .expect("session has no system SSH transport");
        #[cfg(unix)]
        let env = Vec::new();
        // Only a failing system RNG leaves the variables out. ssh.exe then
        // reports the failed login in the terminal.
        #[cfg(windows)]
        let env = self
            .askpass
            .as_ref()
            .expect("system SSH askpass")
            .env()
            .unwrap_or_default();
        ssh::TerminalCommand {
            program: ssh::ssh_program(),
            args: terminal.0.terminal_command(&terminal.1, remote_command),
            env,
        }
    }

    /// Process IDs of the connection's long-lived `ssh` processes. Terminals
    /// and one-off commands start their own.
    #[cfg(feature = "desktop")]
    pub fn process_ids(&self) -> &[u32] {
        &self.processes
    }

    pub fn same_connection(&self, other: &Self) -> bool {
        self.commands.same_channel(&other.commands)
    }

    pub async fn disconnect(&self) -> Result<(), Error> {
        let (send, reply) = oneshot::channel();
        self.commands
            .send(Command::Disconnect(send))
            .await
            .map_err(closed)?;
        reply.await.map_err(closed)?
    }

    pub async fn home_dir(&self) -> Result<PathBuf, Error> {
        self.realpath(".".into()).await
    }

    pub async fn realpath(&self, path: PathBuf) -> Result<PathBuf, Error> {
        self.run(move |sftp| async move { Ok(sftp.fs().canonicalize(remote(&path)).await?) })
            .await
    }

    /// Runs a non-interactive command over the session's `ControlPath`. It
    /// never opens a TTY, forwards the agent or waits for a password. Output is
    /// bounded per stream and a deadline kills the child.
    #[cfg(feature = "desktop")]
    pub async fn exec(&self, command: String, options: ExecOptions) -> Result<ExecOutput, Error> {
        let terminal = self
            .terminal
            .as_ref()
            .ok_or_else(|| io::Error::from(io::ErrorKind::Unsupported))?;
        #[cfg(windows)]
        let channels = self
            .askpass
            .clone()
            .ok_or_else(|| io::Error::from(io::ErrorKind::Unsupported))?;
        let spec = terminal.0.clone();
        let control_dir = terminal.1.clone();
        // The process, the concurrent reads and the wait live inside `run`, on
        // the `vela-network` Tokio worker. That lets the UI thread (which has
        // no reactor) call it, and a disconnection aborts the operation:
        // `kill_on_drop(true)` kills the child `ssh` and the `oneshot` gives
        // the caller `BrokenPipe`.
        self.run(move |_sftp| async move {
            let budget = options.timeout.min(ssh::MAX_EXEC_TIMEOUT);
            let limit = options.max_output_bytes;
            let remote = ssh::exec_remote_command(&command, options.cwd.as_deref());
            let mut child = ssh::exec_process(
                &spec,
                &control_dir,
                &remote,
                #[cfg(windows)]
                &channels,
            )?
            .spawn()?;
            let mut stdout = child.stdout.take().expect("piped stdout");
            let mut stderr = child.stderr.take().expect("piped stderr");
            let out = tokio::spawn(async move { read_capped(&mut stdout, limit).await });
            let err = tokio::spawn(async move { read_capped(&mut stderr, limit).await });

            let started = Instant::now();
            let (exit_code, timed_out) = match timeout(budget, child.wait()).await {
                Ok(status) => (status?.code(), false),
                Err(_) => {
                    let _ = child.start_kill();
                    let _ = timeout(ssh::EXIT_TIMEOUT, child.wait()).await;
                    (None, true)
                }
            };
            let duration = started.elapsed();
            let (stdout, stdout_truncated) = timeout(ssh::EXIT_TIMEOUT, out)
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
            let (stderr, stderr_truncated) = timeout(ssh::EXIT_TIMEOUT, err)
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();

            Ok(ExecOutput {
                exit_code,
                stdout: String::from_utf8_lossy(&stdout).into_owned(),
                stderr: sanitize_stderr(&String::from_utf8_lossy(&stderr), &control_dir),
                stdout_truncated,
                stderr_truncated,
                timed_out,
                duration,
            })
        })
        .await
    }

    pub async fn list_dir(&self, path: PathBuf) -> Result<Vec<Entry>, Error> {
        self.run(move |sftp| async move { sftp::list_dir(&sftp, &path).await })
            .await
    }

    pub async fn stat(&self, path: PathBuf) -> Result<Entry, Error> {
        self.run(move |sftp| async move { sftp::stat(&sftp, &path).await })
            .await
    }

    /// Changes the permissions of a remote path (bits `0o7777`).
    pub async fn chmod(&self, path: PathBuf, mode: u32) -> Result<(), Error> {
        self.run(move |sftp| async move { sftp::chmod(&sftp, &path, mode).await })
            .await
    }

    /// Applies `change` to `paths` and, with a recursive `scope`, inside the
    /// selected folders, without changing or following symbolic links.
    /// `progress` receives the number of items examined and runs on the worker
    /// thread. `cancel` stops the walk between items.
    pub async fn chmod_tree(
        &self,
        paths: Vec<PathBuf>,
        change: permissions::ModeChange,
        scope: permissions::Scope,
        cancel: Arc<AtomicBool>,
        progress: impl Fn(usize) + Send + Sync + 'static,
    ) -> Result<permissions::ChmodOutcome, Error> {
        self.run_cancellable(Some(cancel.clone()), move |sftp| async move {
            Ok(permissions::chmod_tree(&sftp, paths, change, scope, &cancel, &progress).await)
        })
        .await
    }

    /// Reads at most `max_bytes`; the boolean tells whether the file goes on.
    pub async fn read_bytes_limited(
        &self,
        path: PathBuf,
        max_bytes: u64,
    ) -> Result<(Vec<u8>, bool), Error> {
        self.run(move |sftp| async move { sftp::read_bytes_limited(&sftp, &path, max_bytes).await })
            .await
    }

    /// Writes the bytes and closes the SFTP handle before returning.
    pub async fn write_bytes(&self, path: PathBuf, bytes: Vec<u8>) -> Result<(), Error> {
        self.run(move |sftp| async move { sftp::write_bytes(&sftp, &path, bytes).await })
            .await
    }

    pub async fn mkdir(&self, path: PathBuf) -> Result<(), Error> {
        self.run(move |sftp| async move { sftp::mkdir(&sftp, &path).await })
            .await
    }

    /// Creates an empty file exclusively. An occupied name yields AlreadyExists.
    pub async fn create_file(&self, path: PathBuf) -> Result<(), Error> {
        self.run(move |sftp| async move { sftp::create_file(&sftp, &path).await })
            .await
    }

    pub async fn rename(&self, from: PathBuf, to: PathBuf) -> Result<(), Error> {
        self.run(move |sftp| async move {
            transfer::ensure_remote_free(&sftp, &to).await?;
            Ok(sftp.fs().rename(remote(&from), remote(&to)).await?)
        })
        .await
    }

    /// SFTP v3 RENAME rejects an occupied destination.
    #[cfg(feature = "desktop")]
    pub async fn rename_exclusive(&self, from: PathBuf, to: PathBuf) -> Result<(), Error> {
        let connection = self
            .terminal
            .clone()
            .ok_or_else(|| io::Error::from(io::ErrorKind::Unsupported))?;
        #[cfg(windows)]
        let channels = self
            .askpass
            .clone()
            .ok_or_else(|| io::Error::from(io::ErrorKind::Unsupported))?;
        self.run(move |sftp| async move {
            sftp::rename_exclusive(
                &sftp,
                &connection.0,
                &connection.1,
                from,
                to,
                #[cfg(windows)]
                &channels,
            )
            .await
        })
        .await
    }

    pub async fn remove_file(&self, path: PathBuf) -> Result<(), Error> {
        self.run(move |sftp| async move { Ok(sftp.fs().remove_file(remote(&path)).await?) })
            .await
    }

    pub async fn remove_dir(&self, path: PathBuf) -> Result<(), Error> {
        self.run(move |sftp| async move { sftp::remove_dir(&sftp, &path).await })
            .await
    }

    pub async fn remove_tree(&self, path: PathBuf) -> Result<(), Error> {
        self.run(move |sftp| async move { transfer::remove_remote_tree(&sftp, path).await })
            .await
    }

    pub async fn enqueue_transfer(&self, spec: transfer::Spec) -> Result<transfer::Job, Error> {
        if spec.direction == transfer::Direction::Relay {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "A relay needs a source session",
            )
            .into());
        }
        self.queue_transfer(spec, None, None, Default::default())
            .await
    }

    /// Runs an unfinished transfer again: the same operation, asking about
    /// conflicts as usual, after removing the partial files that its earlier
    /// attempts could not (`leftovers` comes from their job). A relay needs its
    /// source session.
    pub async fn retry_transfer(
        &self,
        spec: transfer::Spec,
        relay_source: Option<Session>,
        leftovers: transfer::Leftovers,
    ) -> Result<transfer::Job, Error> {
        if (spec.direction == transfer::Direction::Relay) != relay_source.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Only a relay takes a source session",
            )
            .into());
        }
        self.queue_transfer(spec, None, relay_source, leftovers)
            .await
    }

    /// Stream files from another SFTP session through this session's transfer queue.
    pub async fn enqueue_relay(
        &self,
        source: Session,
        sources: Vec<PathBuf>,
        destination: PathBuf,
    ) -> Result<transfer::Job, Error> {
        self.queue_transfer(
            transfer::Spec {
                direction: transfer::Direction::Relay,
                sources,
                destination,
            },
            None,
            Some(source),
            Default::default(),
        )
        .await
    }

    pub(crate) async fn sftp(&self) -> Result<Arc<Sftp>, Error> {
        self.run(|sftp| async move { Ok(sftp) }).await
    }

    /// Download into a private staging directory with exact names and a byte limit.
    pub async fn enqueue_staging(
        &self,
        sources: Vec<PathBuf>,
        destination: PathBuf,
        limit: u64,
    ) -> Result<transfer::Job, Error> {
        self.queue_transfer(
            transfer::Spec {
                direction: transfer::Direction::Download,
                sources,
                destination,
            },
            Some(limit),
            None,
            Default::default(),
        )
        .await
    }

    async fn queue_transfer(
        &self,
        spec: transfer::Spec,
        staging_limit: Option<u64>,
        relay_source: Option<Session>,
        leftovers: transfer::Leftovers,
    ) -> Result<transfer::Job, Error> {
        let (job, work) = transfer::Work::new(spec, staging_limit, relay_source, leftovers);
        self.commands
            .send(Command::Transfer(work))
            .await
            .map_err(closed)?;
        Ok(job)
    }

    /// Progress callbacks run on the worker thread and should return promptly.
    pub async fn download(
        &self,
        remote: PathBuf,
        local: PathBuf,
        progress: impl Fn(u64) + Send + Sync + 'static,
        cancel: Arc<AtomicBool>,
    ) -> Result<(), Error> {
        self.run_cancellable(Some(cancel.clone()), move |sftp| async move {
            sftp::download(&sftp, &remote, &local, &progress, &cancel).await
        })
        .await
    }

    /// Progress callbacks run on the worker thread and should return promptly.
    pub async fn upload(
        &self,
        local: PathBuf,
        remote: PathBuf,
        progress: impl Fn(u64) + Send + Sync + 'static,
        cancel: Arc<AtomicBool>,
    ) -> Result<(), Error> {
        self.run_cancellable(Some(cancel.clone()), move |sftp| async move {
            sftp::upload(&sftp, &local, &remote, &progress, &cancel).await
        })
        .await
    }

    #[cfg(feature = "desktop")]
    pub(crate) async fn upload_edit(
        &self,
        path: PathBuf,
        canonical: PathBuf,
        snapshot: crate::edit::Snapshot,
        expected: crate::edit::Stamp,
    ) -> Result<crate::edit::Upload, Error> {
        let cancel = Arc::new(AtomicBool::new(false));
        self.run_cancellable(Some(cancel.clone()), move |sftp| async move {
            crate::edit::upload(&sftp, &path, &canonical, snapshot, expected, &cancel).await
        })
        .await
    }

    pub(crate) async fn run<T, F>(
        &self,
        operation: impl FnOnce(Arc<Sftp>) -> F + Send + 'static,
    ) -> Result<T, Error>
    where
        T: Send + 'static,
        F: Future<Output = Result<T, Error>> + Send + 'static,
    {
        self.run_cancellable(None, operation).await
    }

    pub(crate) async fn run_cancellable<T, F>(
        &self,
        cancel: Option<Arc<AtomicBool>>,
        operation: impl FnOnce(Arc<Sftp>) -> F + Send + 'static,
    ) -> Result<T, Error>
    where
        T: Send + 'static,
        F: Future<Output = Result<T, Error>> + Send + 'static,
    {
        let (send, reply) = oneshot::channel();
        let operation = Box::new(move |sftp| -> Job {
            Box::pin(async move {
                if !send.is_closed() {
                    let _ = send.send(operation(sftp).await);
                }
            })
        });
        self.commands
            .send(Command::Operation(operation, cancel))
            .await
            .map_err(closed)?;
        reply.await.map_err(closed)?
    }
}
