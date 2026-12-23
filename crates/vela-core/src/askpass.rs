//! Askpass requests and the helper process entry point.
//!
//! Unix serves prompts on a private Unix socket through a small `/bin/sh`
//! launcher. Windows serves them on a loopback TCP port and points
//! `SSH_ASKPASS` straight at `vela.exe`, which `VELA_ASKPASS_MODE` turns into
//! the helper. Both check the same 64-character random token.

use std::{
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

#[cfg(unix)]
use std::{
    fs::{self, OpenOptions},
    os::unix::{
        fs::{OpenOptionsExt, PermissionsExt},
        net::UnixStream as BlockingStream,
    },
};

use subtle::ConstantTimeEq;
#[cfg(unix)]
use tokio::net::{UnixListener, UnixStream};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    process::Command,
    sync::{oneshot, watch},
    task::{JoinHandle, JoinSet},
    time::{Instant, sleep_until, timeout},
};

use crate::ssh::{Auth, control_dir};

pub(crate) const PROMPT_TIMEOUT: Duration = Duration::from_secs(300);

const MAX_PROMPT: usize = 64 * 1024;
const MAX_REPLY: usize = 1023; // OpenSSH's askpass response buffer, excluding its trailing NUL.
const IO_TIMEOUT: Duration = Duration::from_secs(2);

/// Set for `vela.exe` started as the askpass helper. The prompt is then the
/// first argument, as OpenSSH passes it, without an `askpass` subcommand.
pub const MODE_ENV: &str = "VELA_ASKPASS_MODE";

#[derive(Debug, PartialEq, Eq)]
pub enum Kind {
    Password,
    HostKeyConfirm {
        fingerprint: String,
    },
    Passphrase,
    /// A password or passphrase that may be for a jump host or for any key of
    /// the user's SSH configuration: only the prompt says which.
    Secret,
    Other,
}

pub struct Request {
    pub destination: String,
    pub prompt: String,
    pub hint: Option<String>,
    pub kind: Kind,
    reply: oneshot::Sender<Option<String>>,
    #[cfg(any(test, feature = "dev"))]
    _dev_receiver: Option<oneshot::Receiver<Option<String>>>,
}

impl Request {
    /// A pending request for development captures. The receiver is kept alive
    /// so the dialog is shown instead of being skipped as already answered.
    #[cfg(any(test, feature = "dev"))]
    pub fn fake(destination: impl Into<String>, prompt: impl Into<String>, kind: Kind) -> Self {
        let (reply, _dev_receiver) = oneshot::channel();
        Self {
            destination: destination.into(),
            prompt: prompt.into(),
            hint: None,
            kind,
            reply,
            _dev_receiver: Some(_dev_receiver),
        }
    }

    pub fn is_pending(&self) -> bool {
        !self.reply.is_closed()
    }

    /// Send the response, or refuse the prompt with None. Dropping the request also refuses it.
    pub fn respond(self, answer: Option<String>) {
        let _ = self.reply.send(answer);
    }
}

pub(crate) enum AuthContext {
    Password,
    Agent,
    PrivateKey(PathBuf),
    SshConfig,
}

impl From<&Auth> for AuthContext {
    fn from(auth: &Auth) -> Self {
        match auth {
            Auth::Password => Self::Password,
            Auth::SshConfig { .. } => Self::SshConfig,
            Auth::Agent { identity_pub, .. } => {
                crate::ssh::private_identity(identity_pub).map_or(Self::Agent, Self::PrivateKey)
            }
        }
    }
}

struct PromptContext {
    auth: AuthContext,
    auth_started: AtomicBool,
}

impl PromptContext {
    fn new(auth: AuthContext) -> Self {
        Self {
            auth,
            auth_started: AtomicBool::new(false),
        }
    }

    fn classify(&self, prompt: &str) -> Kind {
        if !self.auth_started.load(Ordering::Acquire)
            && let Some(fingerprint) = host_key_fingerprint(prompt)
        {
            return Kind::HostKeyConfirm {
                fingerprint: fingerprint.to_owned(),
            };
        }
        self.auth_started.store(true, Ordering::Release);
        match &self.auth {
            AuthContext::PrivateKey(path)
                if prompt
                    .strip_prefix("Enter passphrase for key '")
                    .and_then(|prompt| prompt.strip_suffix("': "))
                    .zip(path.to_str())
                    .is_some_and(|(actual, expected)| actual == expected) =>
            {
                Kind::Passphrase
            }
            AuthContext::Password
                if prompt
                    .trim_end()
                    .to_ascii_lowercase()
                    .ends_with("password:") =>
            {
                Kind::Password
            }
            AuthContext::SshConfig
                if prompt.starts_with("Enter passphrase for ")
                    || prompt
                        .trim_end()
                        .to_ascii_lowercase()
                        .ends_with("password:") =>
            {
                Kind::Secret
            }
            _ => Kind::Other,
        }
    }
}

fn host_key_fingerprint(prompt: &str) -> Option<&str> {
    let mut lines = prompt.lines();
    let first = lines.next()?.strip_prefix("The authenticity of host '")?;
    let established = "' can't be established";
    if let Some(first) = first.strip_suffix('.') {
        if !first.ends_with(established) {
            return None;
        }
    } else if !first.ends_with(established)
        || lines.next()? != "but keys of different type are already known for this host."
    {
        return None;
    }
    let line = lines.next()?;
    let (algorithm, fingerprint) = line
        .split_once(" key fingerprint is: ")
        .or_else(|| line.split_once(" key fingerprint is "))?;
    let fingerprint = fingerprint.strip_suffix('.').unwrap_or(fingerprint);
    if algorithm.is_empty()
        || algorithm.chars().any(char::is_control)
        || fingerprint.is_empty()
        || !fingerprint
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b":+/=".contains(&byte))
    {
        return None;
    }
    let last = lines.next_back()?;
    matches!(
        last.trim_end(),
        "Are you sure you want to continue connecting (yes/no/[fingerprint])?"
            | "Are you sure you want to continue connecting (yes/no)?",
    )
    .then_some(fingerprint)
}

fn ct_eq(supplied: &[u8; 64], expected: &[u8]) -> bool {
    bool::from(supplied.as_slice().ct_eq(expected))
}

pub(crate) struct Server {
    directory: PathBuf,
    #[cfg(unix)]
    socket: PathBuf,
    #[cfg(unix)]
    launcher: PathBuf,
    #[cfg(unix)]
    app: PathBuf,
    #[cfg(unix)]
    token: String,
    #[cfg(windows)]
    channels: Arc<Channels>,
    task: Option<JoinHandle<()>>,
    activity: watch::Sender<PromptActivity>,
}

/// State shared by the handlers of one server.
struct Prompter {
    requests: async_channel::Sender<Request>,
    destination: String,
    activity: watch::Sender<PromptActivity>,
    context: PromptContext,
    #[cfg(unix)]
    token: String,
    #[cfg(windows)]
    channels: Arc<Channels>,
}

impl Server {
    pub(crate) fn start(
        app: PathBuf,
        requests: async_channel::Sender<Request>,
        destination: String,
        directory: Option<PathBuf>,
        auth: AuthContext,
    ) -> io::Result<Self> {
        #[cfg(unix)]
        {
            let directory = match directory {
                Some(path) => crate::ssh::isolated_control_dir(&path)?,
                None => control_dir()?,
            };
            let id = random_hex::<8>()?;
            let server = Self {
                socket: directory.join(format!("askpass-{id}.sock")),
                launcher: directory.join(format!("askpass-{id}")),
                directory,
                app,
                token: random_hex::<32>()?,
                task: None,
                activity: watch::Sender::new(PromptActivity::default()),
            };
            server.listen(requests, destination, auth)
        }
        #[cfg(windows)]
        {
            // Isolated control directories serve ControlMaster, which Windows lacks.
            let _ = directory;
            let directory = control_dir()?;
            let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
            listener.set_nonblocking(true)?;
            let channels = Arc::new(Channels::new(app, listener.local_addr()?));
            let server = Self {
                directory,
                channels,
                task: None,
                activity: watch::Sender::new(PromptActivity::default()),
            };
            server.listen(
                tokio::net::TcpListener::from_std(listener)?,
                requests,
                destination,
                auth,
            )
        }
    }

    #[cfg(unix)]
    fn listen(
        mut self,
        requests: async_channel::Sender<Request>,
        destination: String,
        auth: AuthContext,
    ) -> io::Result<Self> {
        // OpenSSH passes exactly one argument (the prompt). The launcher inserts
        // the app's subcommand and works with paths containing spaces.
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(&self.launcher)?
            .write_all(b"#!/bin/sh\nexec \"$VELA_ASKPASS_APP\" askpass \"$@\"\n")?;
        let listener = UnixListener::bind(&self.socket)?;
        fs::set_permissions(&self.socket, fs::Permissions::from_mode(0o600))?;
        let prompter = Arc::new(Prompter {
            requests,
            destination,
            activity: self.activity.clone(),
            context: PromptContext::new(auth),
            token: self.token.clone(),
        });
        self.task = Some(tokio::spawn(async move {
            let mut handlers = JoinSet::new();
            loop {
                tokio::select! {
                    result = listener.accept(), if handlers.len() < 8 => {
                        let Ok((stream, _)) = result else { break };
                        let prompter = prompter.clone();
                        handlers.spawn(async move {
                            let _ = answer_unix(stream, prompter).await;
                        });
                    }
                    _ = handlers.join_next(), if !handlers.is_empty() => {}
                }
            }
        }));
        Ok(self)
    }

    #[cfg(windows)]
    fn listen(
        mut self,
        listener: tokio::net::TcpListener,
        requests: async_channel::Sender<Request>,
        destination: String,
        auth: AuthContext,
    ) -> io::Result<Self> {
        let prompter = Arc::new(Prompter {
            requests,
            destination,
            activity: self.activity.clone(),
            context: PromptContext::new(auth),
            channels: self.channels.clone(),
        });
        self.task = Some(tokio::spawn(async move {
            let mut handlers = JoinSet::new();
            loop {
                tokio::select! {
                    result = listener.accept(), if handlers.len() < 8 => {
                        let Ok((stream, _)) = result else { break };
                        let prompter = prompter.clone();
                        handlers.spawn(async move {
                            let _ = answer_prompt(stream, &prompter).await;
                        });
                    }
                    _ = handlers.join_next(), if !handlers.is_empty() => {}
                }
            }
        }));
        Ok(self)
    }

    pub(crate) fn readiness_timer(&self, budget: Duration) -> impl Future<Output = ()> + use<> {
        readiness_timer(self.activity.subscribe(), Instant::now(), budget)
    }

    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }

    #[cfg(unix)]
    pub(crate) fn configure(&self, command: &mut Command) {
        command
            .env("SSH_ASKPASS", &self.launcher)
            .env("SSH_ASKPASS_REQUIRE", "force")
            .env("VELA_ASKPASS_APP", &self.app)
            .env("VELA_ASKPASS_SOCK", &self.socket)
            .env("VELA_ASKPASS_TOKEN", &self.token);
    }

    /// Each configured `ssh.exe` gets its own token, so a repeated password
    /// prompt from the same process can be told apart from a new process.
    #[cfg(windows)]
    pub(crate) fn configure(&self, command: &mut Command) -> io::Result<()> {
        command.envs(self.channels.env()?);
        Ok(())
    }

    /// Mints askpass variables for further `ssh.exe` processes of this session.
    #[cfg(windows)]
    pub(crate) fn channels(&self) -> Arc<Channels> {
        self.channels.clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
        #[cfg(unix)]
        {
            let _ = fs::remove_file(&self.socket);
            let _ = fs::remove_file(&self.launcher);
        }
        #[cfg(windows)]
        self.channels.forget_password();
    }
}

/// The tokens of one Windows session and its cached password.
#[cfg(windows)]
pub(crate) struct Channels {
    app: PathBuf,
    address: std::net::SocketAddr,
    state: std::sync::Mutex<ChannelState>,
}

#[cfg(windows)]
#[derive(Default)]
struct ChannelState {
    /// A token per `ssh.exe`, and whether that process already received a password.
    tokens: std::collections::VecDeque<([u8; 64], bool, bool)>,
    password: Option<Vec<u8>>,
}

#[cfg(windows)]
const MAX_CHANNELS: usize = 256;

#[cfg(windows)]
impl Channels {
    fn new(app: PathBuf, address: std::net::SocketAddr) -> Self {
        Self {
            app,
            address,
            state: Default::default(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ChannelState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Environment that sends one more `ssh.exe` process's prompts to this server.
    pub(crate) fn env(&self) -> io::Result<Vec<(String, String)>> {
        self.environment(false)
    }

    pub(crate) fn env_cached_only(&self) -> io::Result<Vec<(String, String)>> {
        self.environment(true)
    }

    fn environment(&self, cached_only: bool) -> io::Result<Vec<(String, String)>> {
        let token = random_hex::<32>()?;
        let mut bytes = [0; 64];
        bytes.copy_from_slice(token.as_bytes());
        let mut state = self.lock();
        if state.tokens.len() == MAX_CHANNELS {
            state.tokens.pop_front();
        }
        state.tokens.push_back((bytes, false, cached_only));
        drop(state);
        Ok(vec![
            (
                "SSH_ASKPASS".into(),
                self.app.to_string_lossy().into_owned(),
            ),
            ("SSH_ASKPASS_REQUIRE".into(), "force".into()),
            (MODE_ENV.into(), "1".into()),
            ("VELA_ASKPASS_ADDR".into(), self.address.to_string()),
            ("VELA_ASKPASS_TOKEN".into(), token),
        ])
    }

    /// The channel of a valid token. Every token is compared in full.
    fn authorize(&self, supplied: &[u8; 64]) -> Option<usize> {
        let state = self.lock();
        let mut found = None;
        for (index, (token, _, _)) in state.tokens.iter().enumerate() {
            if ct_eq(supplied, token) {
                found = Some(index);
            }
        }
        found
    }

    /// The cached password for a process that hasn't received one yet. A
    /// second prompt from the same process means the server rejected the
    /// password, so the cache is cleared and the user is asked again.
    fn cached_password(&self, channel: usize) -> Option<String> {
        let mut state = self.lock();
        let state = &mut *state;
        let (_, answered, _) = state.tokens.get_mut(channel)?;
        if *answered {
            if let Some(mut password) = state.password.take() {
                wipe(&mut password);
            }
            return None;
        }
        let password = state.password.as_ref()?;
        let password = String::from_utf8(password.clone()).ok()?;
        *answered = true;
        Some(password)
    }

    fn remember_password(&self, channel: usize, answer: &str) {
        let mut state = self.lock();
        let state = &mut *state;
        if let Some((_, answered, _)) = state.tokens.get_mut(channel) {
            *answered = true;
        }
        if let Some(mut previous) = state.password.replace(answer.as_bytes().to_vec()) {
            wipe(&mut previous);
        }
    }

    fn cached_only(&self, channel: usize) -> bool {
        self.lock().tokens.get(channel).is_none_or(|token| token.2)
    }

    fn forget_password(&self) {
        if let Some(mut password) = self.lock().password.take() {
            wipe(&mut password);
        }
    }
}

#[cfg(windows)]
impl Drop for Channels {
    fn drop(&mut self) {
        self.forget_password();
    }
}

/// Overwrites a secret before its memory is freed.
#[cfg(windows)]
fn wipe(bytes: &mut [u8]) {
    for byte in bytes.iter_mut() {
        // SAFETY: the pointer comes from a live mutable reference.
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
    std::sync::atomic::compiler_fence(Ordering::SeqCst);
}

pub(crate) fn random_hex<const N: usize>() -> io::Result<String> {
    use std::fmt::Write as _;
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    let mut hex = String::with_capacity(2 * N);
    for byte in bytes {
        write!(hex, "{byte:02x}").expect("writing into a String");
    }
    Ok(hex)
}

#[derive(Clone, Copy, Default)]
struct PromptActivity {
    count: usize,
    since: Option<Instant>,
    elapsed: Duration,
}

struct PendingPrompt(watch::Sender<PromptActivity>);

impl PendingPrompt {
    fn start(activity: watch::Sender<PromptActivity>) -> Self {
        activity.send_modify(|state| {
            if state.count == 0 {
                state.since = Some(Instant::now());
            }
            state.count += 1;
        });
        Self(activity)
    }
}

impl Drop for PendingPrompt {
    fn drop(&mut self) {
        self.0.send_modify(|state| {
            state.count -= 1;
            if state.count == 0
                && let Some(since) = state.since.take()
            {
                state.elapsed += since.elapsed();
            }
        });
    }
}

async fn readiness_timer(
    mut activity: watch::Receiver<PromptActivity>,
    started: Instant,
    budget: Duration,
) {
    loop {
        let state = *activity.borrow_and_update();
        if state.since.is_some() {
            if activity.changed().await.is_err() {
                return;
            }
        } else {
            tokio::select! {
                biased;
                changed = activity.changed() => if changed.is_err() { return },
                _ = sleep_until(started + budget + state.elapsed) => return,
            }
        }
    }
}

#[cfg(unix)]
async fn answer_unix(stream: UnixStream, prompter: Arc<Prompter>) -> io::Result<()> {
    check_peer_uid(&stream, unsafe { libc::geteuid() })?;
    answer_prompt(stream, &prompter).await
}

impl Prompter {
    /// The channel that `supplied` authenticates.
    fn authorize(&self, supplied: &[u8; 64]) -> Option<usize> {
        #[cfg(unix)]
        {
            ct_eq(supplied, self.token.as_bytes()).then_some(0)
        }
        #[cfg(windows)]
        {
            self.channels.authorize(supplied)
        }
    }

    fn cached(&self, channel: usize, kind: &Kind) -> Option<String> {
        #[cfg(windows)]
        if *kind == Kind::Password {
            return self.channels.cached_password(channel);
        }
        let _ = (channel, kind);
        None
    }

    fn remember(&self, channel: usize, kind: &Kind, answer: &str) {
        #[cfg(windows)]
        if *kind == Kind::Password {
            self.channels.remember_password(channel, answer);
        }
        let _ = (channel, kind, answer);
    }
}

async fn answer_prompt(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    prompter: &Prompter,
) -> io::Result<()> {
    let request = timeout(IO_TIMEOUT, async {
        let mut supplied = [0; 64];
        stream.read_exact(&mut supplied).await?;
        let Some(channel) = prompter.authorize(&supplied) else {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Invalid askpass token",
            ));
        };
        let hint = read_field(&mut stream).await?;
        let prompt = read_field(&mut stream).await?;
        Ok((channel, hint, prompt))
    })
    .await
    .map_err(io::Error::other)??;
    let (channel, hint, prompt) = request;
    let kind = prompter.context.classify(&prompt);
    let answer = match prompter.cached(channel, &kind) {
        Some(answer) => Some(answer),
        None => {
            #[cfg(windows)]
            if prompter.channels.cached_only(channel) {
                return Ok(());
            }
            let (reply, answer) = oneshot::channel();
            let request = Request {
                destination: prompter.destination.clone(),
                kind,
                hint: (!hint.is_empty()).then_some(hint),
                prompt,
                reply,
                #[cfg(any(test, feature = "dev"))]
                _dev_receiver: None,
            };
            let kind = classify_copy(&request.kind);
            let _pending = PendingPrompt::start(prompter.activity.clone());
            let answer = timeout(PROMPT_TIMEOUT, async {
                prompter.requests.send(request).await.ok()?;
                answer.await.ok().flatten()
            })
            .await
            .ok()
            .flatten();
            if let Some(answer) = &answer {
                prompter.remember(channel, &kind, answer);
            }
            answer
        }
    };
    if let Some(answer) =
        answer.filter(|value| value.len() <= MAX_REPLY && !value.contains(['\r', '\n', '\0']))
    {
        timeout(IO_TIMEOUT, async {
            stream.write_u8(1).await?;
            stream.write_all(answer.as_bytes()).await
        })
        .await
        .map_err(io::Error::other)??;
    }
    Ok(())
}

/// The prompt kind without the fingerprint, which the cache never needs.
fn classify_copy(kind: &Kind) -> Kind {
    match kind {
        Kind::Password => Kind::Password,
        Kind::Passphrase => Kind::Passphrase,
        Kind::HostKeyConfirm { .. } | Kind::Secret | Kind::Other => Kind::Other,
    }
}

#[cfg(unix)]
fn check_peer_uid(stream: &UnixStream, uid: u32) -> io::Result<()> {
    if stream.peer_cred()?.uid() == uid {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Invalid askpass peer UID",
        ))
    }
}

async fn read_field(stream: &mut (impl AsyncRead + Unpin)) -> io::Result<String> {
    let length = stream.read_u32().await? as usize;
    if length > MAX_PROMPT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid askpass field length",
        ));
    }
    let mut bytes = vec![0; length];
    stream.read_exact(&mut bytes).await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Run the askpass helper without starting UI or a Tokio runtime.
pub fn client_main() -> i32 {
    match request_reply() {
        Ok(Some(reply)) => i32::from(io::stdout().lock().write_all(&reply).is_err()),
        Ok(None) => 1,
        Err(error) => {
            eprintln!("Vela askpass: {error}");
            1
        }
    }
}

fn request_reply() -> io::Result<Option<Vec<u8>>> {
    #[cfg(unix)]
    let socket = std::env::var_os("VELA_ASKPASS_SOCK").ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "VELA_ASKPASS_SOCK is missing")
    })?;
    #[cfg(windows)]
    let address = std::env::var("VELA_ASKPASS_ADDR")
        .ok()
        .and_then(|address| address.parse::<std::net::SocketAddr>().ok())
        .filter(|address| address.ip().is_loopback())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "VELA_ASKPASS_ADDR is missing or invalid",
            )
        })?;
    let token = std::env::var("VELA_ASKPASS_TOKEN")
        .ok()
        .filter(|token| token.len() == 64)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "VELA_ASKPASS_TOKEN is missing or invalid",
            )
        })?;
    // OpenSSH runs `vela.exe <prompt>` directly in helper mode, or the Unix
    // launcher runs `vela askpass <prompt>`.
    let prompt_index = if std::env::var_os(MODE_ENV).is_some() {
        1
    } else {
        2
    };
    let prompt = std::env::args_os()
        .nth(prompt_index)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "SSH prompt is missing"))?;
    let hint = std::env::var_os("SSH_ASKPASS_PROMPT").unwrap_or_default();
    #[cfg(unix)]
    let mut stream = BlockingStream::connect(socket)?;
    #[cfg(windows)]
    let mut stream = std::net::TcpStream::connect_timeout(&address, IO_TIMEOUT)?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    stream.set_read_timeout(Some(PROMPT_TIMEOUT + IO_TIMEOUT * 2))?;
    stream.write_all(token.as_bytes())?;
    for field in [hint, prompt] {
        let field = field.as_encoded_bytes();
        if field.len() > MAX_PROMPT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "SSH prompt is too long",
            ));
        }
        stream.write_all(&(field.len() as u32).to_be_bytes())?;
        stream.write_all(field)?;
    }
    let mut answer = Vec::new();
    stream
        .take((MAX_REPLY + 2) as u64)
        .read_to_end(&mut answer)?;
    Ok((answer.first() == Some(&1) && answer.len() <= MAX_REPLY + 1).then(|| answer.split_off(1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_classification_checks_auth_mode_and_key_path() {
        let prompt = "Enter passphrase for key '/tmp/c': ";
        for auth in [AuthContext::Password, AuthContext::Agent] {
            assert_eq!(PromptContext::new(auth).classify(prompt), Kind::Other);
        }
        let key = PromptContext::new(AuthContext::PrivateKey("/tmp/c".into()));
        assert_eq!(key.classify(prompt), Kind::Passphrase);
        assert_eq!(
            key.classify("Enter passphrase for key '/tmp/d': "),
            Kind::Other
        );
        assert_eq!(
            key.classify("Enter passphrase for key '/tmp/c': extra"),
            Kind::Other
        );
        let password = PromptContext::new(AuthContext::Password);
        assert_eq!(password.classify("user@host's password: "), Kind::Password);
        assert_eq!(password.classify("Verification code: "), Kind::Other);
        let config = PromptContext::new(AuthContext::SshConfig);
        assert_eq!(config.classify(prompt), Kind::Secret);
        assert_eq!(config.classify("ana@jump's password: "), Kind::Secret);
        assert_eq!(config.classify("Verification code: "), Kind::Other);
    }

    #[test]
    fn host_confirmation_requires_the_full_prompt_before_authentication() {
        let host_key = concat!(
            "The authenticity of host 'example (192.0.2.1)' can't be established.\n",
            "ED25519 key fingerprint is: SHA256:abcdefgh\n",
            "This key is not known by any other names.\n",
            "Are you sure you want to continue connecting (yes/no/[fingerprint])? ",
        );
        for auth in [AuthContext::Password, AuthContext::Agent] {
            let context = PromptContext::new(auth);
            assert_eq!(
                context.classify(host_key),
                Kind::HostKeyConfirm {
                    fingerprint: "SHA256:abcdefgh".into()
                },
            );
            assert_eq!(
                context.classify("ED25519 key fingerprint is SHA256:abcdefgh"),
                Kind::Other
            );
            assert_eq!(context.classify(host_key), Kind::Other);
        }
    }

    #[test]
    fn token_comparison_checks_every_byte_and_length() {
        let token = [b'a'; 64];
        assert!(ct_eq(&token, &token));
        for index in [0, 31, 63] {
            let mut wrong = token;
            wrong[index] ^= 1;
            assert!(!ct_eq(&wrong, &token));
        }
        assert!(!ct_eq(&token, &token[..63]));
    }

    #[test]
    fn pub_key_with_sibling_private_key_allows_matching_passphrase_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let pub_only = dir.path().join("agent_only.pub");
        std::fs::write(&pub_only, "ssh-ed25519 AAAA").unwrap();
        let auth = Auth::Agent {
            identity_pub: pub_only,
            agent_socket: None,
        };
        assert_eq!(
            PromptContext::new(AuthContext::from(&auth)).classify(&format!(
                "Enter passphrase for key '{}': ",
                dir.path().join("agent_only").display()
            )),
            Kind::Other
        );

        let private = dir.path().join("id_ed25519");
        let public = dir.path().join("id_ed25519.pub");
        std::fs::write(&private, "private").unwrap();
        std::fs::write(&public, "ssh-ed25519 AAAA").unwrap();
        let auth = Auth::Agent {
            identity_pub: public,
            agent_socket: None,
        };
        let context = PromptContext::new(AuthContext::from(&auth));
        assert_eq!(
            context.classify(&format!(
                "Enter passphrase for key '{}': ",
                private.display()
            )),
            Kind::Passphrase
        );
        assert_eq!(
            context.classify("Enter passphrase for key '/other/key': "),
            Kind::Other
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn peer_uid_must_match() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("peer.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let (_client, accepted) = tokio::join!(UnixStream::connect(&socket), listener.accept());
        let _client = _client.unwrap();
        let (stream, _) = accepted.unwrap();
        let uid = unsafe { libc::geteuid() };
        assert!(check_peer_uid(&stream, uid).is_ok());
        assert_eq!(
            check_peer_uid(&stream, uid ^ 1).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rejects_incorrect_token_without_forwarding_a_prompt() {
        let (send, requests) = async_channel::bounded(1);
        let server = Server::start(
            PathBuf::from("/unused"),
            send,
            "test".into(),
            None,
            AuthContext::Password,
        )
        .unwrap();
        assert_eq!(
            fs::metadata(&server.socket).unwrap().permissions().mode() & 0o777,
            0o600
        );
        timeout(IO_TIMEOUT, async {
            let mut stream = UnixStream::connect(&server.socket).await.unwrap();
            let mut wrong_token = server.token.clone().into_bytes();
            wrong_token[0] ^= 1;
            stream.write_all(&wrong_token).await.unwrap();
            assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
            assert!(requests.is_empty());
        })
        .await
        .unwrap();
    }

    #[cfg(windows)]
    mod windows {
        use super::*;
        use std::collections::HashMap;
        use tokio::net::TcpStream;

        fn start(auth: AuthContext) -> (Server, async_channel::Receiver<Request>) {
            let (send, requests) = async_channel::bounded(4);
            let server = Server::start(
                PathBuf::from(r"C:\unused\vela.exe"),
                send,
                "test".into(),
                None,
                auth,
            )
            .unwrap();
            (server, requests)
        }

        /// One OpenSSH-style `ssh.exe` channel: its askpass variables.
        fn channel(server: &Server) -> HashMap<String, String> {
            server.channels().env().unwrap().into_iter().collect()
        }

        /// Sends one prompt the way the helper does and returns the reply.
        async fn ask(env: &HashMap<String, String>, prompt: &str) -> Option<String> {
            let address: std::net::SocketAddr = env["VELA_ASKPASS_ADDR"].parse().unwrap();
            assert!(address.ip().is_loopback());
            let mut stream = TcpStream::connect(address).await.unwrap();
            stream
                .write_all(env["VELA_ASKPASS_TOKEN"].as_bytes())
                .await
                .unwrap();
            for field in ["", prompt] {
                stream.write_u32(field.len() as u32).await.unwrap();
                stream.write_all(field.as_bytes()).await.unwrap();
            }
            let mut reply = Vec::new();
            stream.read_to_end(&mut reply).await.unwrap();
            (reply.first() == Some(&1)).then(|| String::from_utf8(reply[1..].to_vec()).unwrap())
        }

        /// Answers the next forwarded prompt with `answer`.
        async fn reply(requests: &async_channel::Receiver<Request>, answer: &str) -> Kind {
            let request = timeout(IO_TIMEOUT, requests.recv()).await.unwrap().unwrap();
            let kind = classify_copy(&request.kind);
            request.respond(Some(answer.into()));
            kind
        }

        #[tokio::test]
        async fn cached_only_never_forwards_a_prompt() {
            let (server, requests) = start(AuthContext::Password);
            let channels = server.channels();
            let env = channels.env_cached_only().unwrap().into_iter().collect();
            assert_eq!(
                timeout(Duration::from_secs(1), ask(&env, "user@host's password: "))
                    .await
                    .unwrap(),
                None
            );
            assert!(requests.is_empty());
            channels.remember_password(0, "cached");
            let env = channels.env_cached_only().unwrap().into_iter().collect();
            assert_eq!(
                timeout(Duration::from_secs(1), ask(&env, "user@host's password: "))
                    .await
                    .unwrap()
                    .as_deref(),
                Some("cached")
            );
            assert_eq!(
                timeout(Duration::from_secs(1), ask(&env, "user@host's password: "))
                    .await
                    .unwrap(),
                None
            );
            assert!(channels.lock().password.is_none());
            assert!(requests.is_empty());
        }

        /// Win32-OpenSSH starts the helper itself as `SSH_ASKPASS`, passes the
        /// prompt as its only argument and reads the answer from its stdout.
        /// `ssh-keygen -y` asks for a key passphrase without needing a server.
        #[tokio::test]
        async fn win32_openssh_runs_the_helper_and_reads_its_reply() {
            // Cargo builds the helper binary beside the test executable's folder.
            // VELA_TEST_ASKPASS_HELPER can name a release vela.exe instead.
            let helper = std::env::var_os("VELA_TEST_ASKPASS_HELPER")
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    std::env::current_exe()
                        .unwrap()
                        .parent()
                        .and_then(Path::parent)
                        .unwrap()
                        .join("vela-askpass.exe")
                });
            let keygen = crate::platform::system_tool(r"OpenSSH\ssh-keygen.exe");
            if !helper.is_file() || !keygen.is_absolute() {
                eprintln!("skipped: the askpass helper or Windows OpenSSH is missing");
                return;
            }
            let dir = tempfile::tempdir().unwrap();
            let key = dir.path().join("clave con espacios");
            let passphrase = "a&b|c^d%e \"f\" g";
            let created = std::process::Command::new(&keygen)
                .args(["-q", "-t", "ed25519", "-N", passphrase, "-f"])
                .arg(&key)
                .output()
                .unwrap();
            assert!(created.status.success(), "{created:?}");

            let (send, requests) = async_channel::bounded(4);
            let server =
                Server::start(helper, send, "test".into(), None, AuthContext::Agent).unwrap();
            let mut command = Command::new(&keygen);
            command
                .args(["-y", "-f"])
                .arg(&key)
                .stdin(std::process::Stdio::null())
                .creation_flags(crate::platform::CREATE_NO_WINDOW);
            server.configure(&mut command).unwrap();
            let (output, kind) = tokio::join!(command.output(), reply(&requests, passphrase));
            let output = output.unwrap();
            assert_eq!(kind, Kind::Other);
            assert!(output.status.success(), "{output:?}");
            assert!(output.stdout.starts_with(b"ssh-ed25519 "), "{output:?}");
        }

        #[tokio::test]
        async fn helper_variables_point_ssh_at_vela_exe() {
            let (server, _requests) = start(AuthContext::Password);
            let env = channel(&server);
            assert_eq!(env["SSH_ASKPASS"], r"C:\unused\vela.exe");
            assert_eq!(env["SSH_ASKPASS_REQUIRE"], "force");
            assert_eq!(env[MODE_ENV], "1");
            let token = &env["VELA_ASKPASS_TOKEN"];
            assert_eq!(token.len(), 64);
            assert!(token.bytes().all(|byte| byte.is_ascii_hexdigit()));
            assert_ne!(token, &channel(&server)["VELA_ASKPASS_TOKEN"]);
        }

        #[tokio::test]
        async fn answers_prompts_over_loopback_tcp() {
            let (server, requests) = start(AuthContext::Agent);
            let env = channel(&server);
            let (answer, kind) =
                tokio::join!(ask(&env, "Verification code: "), reply(&requests, "123456"));
            assert_eq!(kind, Kind::Other);
            assert_eq!(answer.as_deref(), Some("123456"));
        }

        #[tokio::test]
        async fn rejects_incorrect_token_without_forwarding_a_prompt() {
            let (server, requests) = start(AuthContext::Password);
            let env = channel(&server);
            timeout(IO_TIMEOUT, async {
                let address: std::net::SocketAddr = env["VELA_ASKPASS_ADDR"].parse().unwrap();
                let mut stream = TcpStream::connect(address).await.unwrap();
                let mut wrong_token = env["VELA_ASKPASS_TOKEN"].clone().into_bytes();
                wrong_token[0] ^= 1;
                stream.write_all(&wrong_token).await.unwrap();
                assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
                assert!(requests.is_empty());
            })
            .await
            .unwrap();
        }

        #[tokio::test]
        async fn a_new_process_reuses_the_session_password() {
            let (server, requests) = start(AuthContext::Password);
            let sftp = channel(&server);
            let (answer, kind) = tokio::join!(
                ask(&sftp, "user@host's password: "),
                reply(&requests, "secreto")
            );
            assert_eq!(kind, Kind::Password);
            assert_eq!(answer.as_deref(), Some("secreto"));

            // The terminal's ssh.exe gets the password without a dialog.
            let terminal = channel(&server);
            assert_eq!(
                ask(&terminal, "user@host's password: ").await.as_deref(),
                Some("secreto")
            );
            assert!(requests.is_empty());
        }

        #[tokio::test]
        async fn a_repeated_prompt_clears_the_cache_and_asks_the_user() {
            let (server, requests) = start(AuthContext::Password);
            let sftp = channel(&server);
            let (_, _) = tokio::join!(
                ask(&sftp, "user@host's password: "),
                reply(&requests, "antigua")
            );
            let terminal = channel(&server);
            assert_eq!(
                ask(&terminal, "user@host's password: ").await.as_deref(),
                Some("antigua")
            );
            // The server rejected the cached password: the same process asks again.
            let (answer, kind) = tokio::join!(
                ask(&terminal, "user@host's password: "),
                reply(&requests, "nueva")
            );
            assert_eq!(kind, Kind::Password);
            assert_eq!(answer.as_deref(), Some("nueva"));
            // The next process uses the new password, still without a dialog.
            assert_eq!(
                ask(&channel(&server), "user@host's password: ")
                    .await
                    .as_deref(),
                Some("nueva")
            );
            assert!(requests.is_empty());
        }

        #[tokio::test]
        async fn a_rejected_password_is_never_answered_from_the_cache() {
            let (server, requests) = start(AuthContext::Password);
            let sftp = channel(&server);
            let (_, _) = tokio::join!(
                ask(&sftp, "user@host's password: "),
                reply(&requests, "mala")
            );
            // A second prompt from the first process must reach the user.
            let (answer, _) = tokio::join!(
                ask(&sftp, "user@host's password: "),
                reply(&requests, "buena")
            );
            assert_eq!(answer.as_deref(), Some("buena"));
        }

        #[tokio::test]
        async fn only_passwords_are_cached_and_the_cache_is_wiped_on_drop() {
            let (server, requests) = start(AuthContext::Password);
            let first = channel(&server);
            let (_, kind) = tokio::join!(
                ask(&first, "Verification code: "),
                reply(&requests, "111111")
            );
            assert_eq!(kind, Kind::Other);
            let second = channel(&server);
            let (answer, _) = tokio::join!(
                ask(&second, "Verification code: "),
                reply(&requests, "222222")
            );
            assert_eq!(answer.as_deref(), Some("222222"));

            let (_, _) = tokio::join!(
                ask(&first, "user@host's password: "),
                reply(&requests, "secreto")
            );
            let channels = server.channels();
            assert!(channels.lock().password.is_some());
            drop(server);
            assert!(channels.lock().password.is_none());
        }
    }
}
