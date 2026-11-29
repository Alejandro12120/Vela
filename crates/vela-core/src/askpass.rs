//! Askpass requests and the helper process entry point.

use std::{
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    os::unix::{
        fs::{OpenOptionsExt, PermissionsExt},
        net::UnixStream as BlockingStream,
    },
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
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

#[derive(Debug, PartialEq, Eq)]
pub enum Kind {
    Password,
    HostKeyConfirm { fingerprint: String },
    Passphrase,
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
}

impl From<&Auth> for AuthContext {
    fn from(auth: &Auth) -> Self {
        match auth {
            Auth::Password => Self::Password,
            Auth::Agent { identity_pub, .. }
                if identity_pub.extension().is_none_or(|ext| ext != "pub") =>
            {
                Self::PrivateKey(identity_pub.clone())
            }
            Auth::Agent { identity_pub, .. } => {
                let sibling = identity_pub.with_extension("");
                if sibling.is_file() {
                    Self::PrivateKey(sibling)
                } else {
                    Self::Agent
                }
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
    socket: PathBuf,
    launcher: PathBuf,
    app: PathBuf,
    token: String,
    task: Option<JoinHandle<()>>,
    activity: watch::Sender<PromptActivity>,
}

impl Server {
    pub(crate) fn start(
        app: PathBuf,
        requests: async_channel::Sender<Request>,
        destination: String,
        directory: Option<PathBuf>,
        auth: AuthContext,
    ) -> io::Result<Self> {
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
        let context = Arc::new(PromptContext::new(auth));
        let token = self.token.clone();
        let activity = self.activity.clone();
        self.task = Some(tokio::spawn(async move {
            let mut handlers = JoinSet::new();
            loop {
                tokio::select! {
                    result = listener.accept(), if handlers.len() < 8 => {
                        let Ok((stream, _)) = result else { break };
                        let token = token.clone();
                        let requests = requests.clone();
                        let destination = destination.clone();
                        let activity = activity.clone();
                        let context = context.clone();
                        handlers.spawn(async move {
                            let _ = answer_prompt(stream, token, requests, destination, activity, context).await;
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

    pub(crate) fn configure(&self, command: &mut Command) {
        command
            .env("SSH_ASKPASS", &self.launcher)
            .env("SSH_ASKPASS_REQUIRE", "force")
            .env("VELA_ASKPASS_APP", &self.app)
            .env("VELA_ASKPASS_SOCK", &self.socket)
            .env("VELA_ASKPASS_TOKEN", &self.token);
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
        let _ = fs::remove_file(&self.socket);
        let _ = fs::remove_file(&self.launcher);
    }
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

async fn answer_prompt(
    mut stream: UnixStream,
    token: String,
    requests: async_channel::Sender<Request>,
    destination: String,
    activity: watch::Sender<PromptActivity>,
    context: Arc<PromptContext>,
) -> io::Result<()> {
    check_peer_uid(&stream, unsafe { libc::geteuid() })?;
    let request = timeout(IO_TIMEOUT, async {
        let mut supplied = [0; 64];
        stream.read_exact(&mut supplied).await?;
        if !ct_eq(&supplied, token.as_bytes()) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Invalid askpass token",
            ));
        }
        let hint = read_field(&mut stream).await?;
        let prompt = read_field(&mut stream).await?;
        Ok((hint, prompt))
    })
    .await
    .map_err(io::Error::other)??;
    let (hint, prompt) = request;
    let (reply, answer) = oneshot::channel();
    let request = Request {
        destination,
        kind: context.classify(&prompt),
        hint: (!hint.is_empty()).then_some(hint),
        prompt,
        reply,
        #[cfg(any(test, feature = "dev"))]
        _dev_receiver: None,
    };
    let _pending = PendingPrompt::start(activity);
    let answer = timeout(PROMPT_TIMEOUT, async {
        requests.send(request).await.ok()?;
        answer.await.ok().flatten()
    })
    .await
    .ok()
    .flatten();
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

async fn read_field(stream: &mut UnixStream) -> io::Result<String> {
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
    let socket = std::env::var_os("VELA_ASKPASS_SOCK").ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "VELA_ASKPASS_SOCK is missing")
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
    let prompt = std::env::args_os()
        .nth(2)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "SSH prompt is missing"))?;
    let hint = std::env::var_os("SSH_ASKPASS_PROMPT").unwrap_or_default();
    let mut stream = BlockingStream::connect(socket)?;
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
        fs::write(&pub_only, "ssh-ed25519 AAAA").unwrap();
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
        fs::write(&private, "private").unwrap();
        fs::write(&public, "ssh-ed25519 AAAA").unwrap();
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
}
