use std::{
    ffi::OsString,
    fs::{self, DirBuilder},
    io,
    os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt},
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    time::{Duration, Instant},
};

use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    process::{Child, Command},
    task::JoinHandle,
    time::{sleep, timeout},
};

use crate::{Error, askpass};

pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_millis(100);
pub(crate) const EXIT_TIMEOUT: Duration = Duration::from_secs(2);

/// Límite duro de duración de un comando no interactivo.
pub const MAX_EXEC_TIMEOUT: Duration = Duration::from_secs(300);
/// Tope de salida capturada por stream cuando no se indica otro valor.
pub const DEFAULT_MAX_EXEC_OUTPUT: usize = 64 * 1024;

/// Opciones de un comando remoto no interactivo ejecutado sobre el `ControlPath`
/// de una sesión activa.
#[derive(Clone, Debug)]
pub struct ExecOptions {
    /// Directorio de trabajo remoto. Se envuelve con [`shell_quote`] antes de
    /// anteponerlo al comando, nunca se concatena sin escapar.
    pub cwd: Option<String>,
    pub timeout: Duration,
    /// Tope duro de bytes acumulados por stream (stdout y stderr por separado).
    pub max_output_bytes: usize,
}

impl Default for ExecOptions {
    fn default() -> Self {
        Self {
            cwd: None,
            timeout: Duration::from_secs(30),
            max_output_bytes: DEFAULT_MAX_EXEC_OUTPUT,
        }
    }
}

/// Resultado de un comando remoto no interactivo.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct ExecOutput {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
    pub timed_out: bool,
    pub duration: Duration,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Auth {
    Agent {
        identity_pub: PathBuf,
        agent_socket: Option<PathBuf>,
    },
    Password,
}

#[derive(Clone, Debug)]
pub struct ConnectionSpec {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub auth: Auth,
    pub display_name: Option<String>,
    #[doc(hidden)]
    pub server_id: Option<String>,
    #[doc(hidden)]
    pub ssh_config: Option<PathBuf>,
    #[doc(hidden)]
    pub known_hosts: Option<PathBuf>,
}

impl ConnectionSpec {
    pub fn new(host: String, port: u16, user: String, auth: Auth) -> Self {
        Self {
            host,
            port,
            user,
            auth,
            display_name: None,
            server_id: None,
            ssh_config: None,
            known_hosts: None,
        }
    }

    pub fn destination(&self) -> String {
        self.display_name
            .clone()
            .unwrap_or_else(|| format!("{}@{}:{}", self.user, self.host, self.port))
    }

    pub(crate) fn argv(&self, control_dir: &Path, mode: &[&str], remote: &[&str]) -> Vec<OsString> {
        let mut args: Vec<_> = mode.iter().map(OsString::from).collect();
        if let Some(path) = &self.ssh_config {
            args.extend(["-F".into(), path.into()]);
        }
        if let Some(path) = &self.known_hosts {
            args.extend(["-o".into(), option_path("UserKnownHostsFile", path)]);
        }
        match &self.auth {
            Auth::Agent {
                identity_pub,
                agent_socket,
            } => {
                args.extend(
                    [
                        "-o",
                        "IdentitiesOnly=yes",
                        "-o",
                        "PasswordAuthentication=no",
                        "-o",
                        "KbdInteractiveAuthentication=no",
                    ]
                    .map(OsString::from),
                );
                args.extend(["-o".into(), option_path("IdentityFile", identity_pub)]);
                if let Some(path) = agent_socket {
                    args.extend(["-o".into(), option_path("IdentityAgent", path)]);
                }
            }
            Auth::Password => args.extend(
                [
                    "-o",
                    "PreferredAuthentications=password,keyboard-interactive",
                    "-o",
                    "PubkeyAuthentication=no",
                ]
                .map(OsString::from),
            ),
        }
        // Profiles may use different credentials or folders on the same SSH
        // endpoint. Keep their masters independent even when OpenSSH's %C matches.
        let control = self.control_prefix().map_or_else(
            || control_dir.join("%C"),
            |prefix| control_dir.join(format!("{prefix}%C")),
        );
        args.extend(["-o".into(), option_path("ControlPath", &control)]);
        args.extend(
            [
                "-o",
                "StrictHostKeyChecking=ask",
                "-o",
                "ServerAliveInterval=15",
                "-o",
                "ServerAliveCountMax=3",
                "-p",
            ]
            .map(OsString::from),
        );
        args.extend([
            self.port.to_string().into(),
            "--".into(),
            format!("{}@{}", self.user, self.host).into(),
        ]);
        args.extend(remote.iter().map(OsString::from));
        args
    }

    fn control_prefix(&self) -> Option<String> {
        self.server_id.as_ref().map(|id| {
            let digest = Sha256::digest(id.as_bytes());
            let prefix = u64::from_be_bytes(digest[..8].try_into().expect("8 digest bytes"));
            format!("{prefix:016x}-")
        })
    }
}

impl ConnectionSpec {
    /// Arguments for an interactive `ssh` that rides on the session's master
    /// connection through the same `ControlPath` as the SFTP channel, so it
    /// needs no new authentication. `remote_command` runs in a terminal.
    pub fn terminal_command(&self, control_dir: &Path, remote_command: &str) -> Vec<OsString> {
        self.argv(
            control_dir,
            &["-o", "ControlMaster=no", "-o", "BatchMode=yes", "-t"],
            &[remote_command],
        )
    }

    /// Arguments for a non-interactive command on the same master connection.
    /// Agent forwarding and all forwardings are disabled, no TTY is allocated
    /// and batch mode guarantees that `ssh` never prompts for credentials.
    pub fn exec_command(&self, control_dir: &Path, remote_command: &str) -> Vec<OsString> {
        self.argv(
            control_dir,
            &[
                "-o",
                "ControlMaster=no",
                "-o",
                "BatchMode=yes",
                "-o",
                "ForwardAgent=no",
                "-o",
                "ClearAllForwardings=yes",
                "-T",
            ],
            &[remote_command],
        )
    }
}

/// Compone el comando remoto, anteponiendo un `cd` escapado cuando hay `cwd`.
pub fn exec_remote_command(command: &str, cwd: Option<&str>) -> String {
    match cwd {
        Some(directory) => format!("cd {} && {command}", shell_quote(directory)),
        None => command.to_owned(),
    }
}

/// Quote one shell word. Backslash, quote and history expansion characters
/// are escaped outside single quotes to work across OpenSSH login shells.
pub fn shell_quote(value: &str) -> String {
    let mut quoted = String::from("'");
    for ch in value.chars() {
        if matches!(ch, '\\' | '\'' | '!') {
            quoted.push_str("'\\");
            quoted.push(ch);
            quoted.push('\'');
        } else {
            quoted.push(ch);
        }
    }
    quoted.push('\'');
    quoted
}

fn valid_shell_path(path: &str) -> bool {
    !path.contains(['\n', '\r', '\0'])
}

/// Start a login shell in the directory shown by the remote pane.
pub fn terminal_start_command(directory: &str) -> String {
    if valid_shell_path(directory) {
        format!(
            "exec /bin/sh -c 'export COLORTERM=truecolor; cd -- \"$1\" 2>/dev/null; exec \"$SHELL\" -l' sh {}",
            shell_quote(directory),
        )
    } else {
        "exec /bin/sh -c 'export COLORTERM=truecolor; exec \"$SHELL\" -l'".into()
    }
}

/// Remote command that runs `name` from `directory`, then leaves a login shell
/// open. A file without an execute bit goes through `sh`.
pub fn run_script_command(directory: &str, name: &str, executable: bool) -> io::Result<String> {
    if !valid_shell_path(directory) || !valid_shell_path(name) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "The folder or filename contains a newline, carriage return, or NUL.",
        ));
    }
    let runner = if executable { "" } else { "sh " };
    let script =
        format!("export COLORTERM=truecolor; cd -- \"$1\" && {runner}\"$2\"; exec \"$SHELL\" -l");
    Ok(format!(
        "exec /bin/sh -c {} sh {} {}",
        shell_quote(&script),
        shell_quote(directory),
        shell_quote(&format!("./{name}")),
    ))
}

fn option_path(key: &str, path: &Path) -> OsString {
    let mut option = OsString::from(format!("{key}="));
    // ssh parses the value as an ssh_config field, even though argv is already split.
    let bytes = path.as_os_str().as_encoded_bytes();
    if bytes
        .iter()
        .any(|byte| matches!(byte, b' ' | b'\t' | b'"' | b'\\' | b'#' | b'\''))
    {
        use std::os::unix::ffi::OsStringExt;
        let mut quoted = vec![b'"'];
        for &byte in bytes {
            if matches!(byte, b'"' | b'\\') {
                quoted.push(b'\\');
            }
            quoted.push(byte);
        }
        quoted.push(b'"');
        option.push(OsString::from_vec(quoted));
    } else {
        option.push(path);
    }
    option
}

pub(crate) fn control_dir() -> io::Result<PathBuf> {
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    let path = PathBuf::from(format!("/tmp/vela-{uid}"));
    match DirBuilder::new().mode(0o700).create(&path) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err),
    }
    validate_control_dir(&path, uid)?;
    Ok(path)
}

fn validate_control_dir(path: &Path, uid: u32) -> io::Result<PathBuf> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o7777 != 0o700 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{} must be a directory owned by UID {uid} with mode 0700",
                path.display()
            ),
        ));
    }
    let path = path.canonicalize()?;
    check_control_path(&path)?;
    Ok(path)
}

pub(crate) fn isolated_control_dir(path: &Path) -> io::Result<PathBuf> {
    // SAFETY: geteuid has no preconditions.
    let path = validate_control_dir(path, unsafe { libc::geteuid() })?;
    if path
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .any(|byte| matches!(byte, b'%' | b'$'))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "SSH control directory contains OpenSSH expansion characters",
        ));
    }
    Ok(path)
}

fn check_control_path(dir: &Path) -> io::Result<()> {
    // OpenSSH expands %C to 40 bytes and uses a 17-byte temporary suffix.
    const CONTROL_BASENAME_AND_SUFFIX_BYTES: usize = 1 + 40 + 17;
    if dir.as_os_str().len() + CONTROL_BASENAME_AND_SUFFIX_BYTES > 100 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "SSH ControlPath is too long for the temporary Unix socket",
        ));
    }
    Ok(())
}

/// Existing Bitwarden agent sockets for the desktop package on this platform.
pub fn bitwarden_agent_sockets() -> Vec<PathBuf> {
    // https://bitwarden.com/help/ssh-agent/
    let Some(home) = std::env::home_dir() else {
        return Vec::new();
    };
    #[cfg(target_os = "macos")]
    let paths = [
        "Library/Containers/com.bitwarden.desktop/Data/.bitwarden-ssh-agent.sock",
        ".bitwarden-ssh-agent.sock",
    ];
    #[cfg(target_os = "linux")]
    let paths = [
        ".bitwarden-ssh-agent.sock",
        "snap/bitwarden/current/.bitwarden-ssh-agent.sock",
        ".var/app/com.bitwarden.desktop/data/.bitwarden-ssh-agent.sock",
    ];
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let paths: [&str; 0] = [];
    paths
        .into_iter()
        .map(|path| home.join(path))
        .filter(|path| fs::metadata(path).is_ok_and(|metadata| metadata.file_type().is_socket()))
        .collect()
}

const ASKPASS_ENV: &[&str] = &[
    "SSH_ASKPASS",
    "SSH_ASKPASS_REQUIRE",
    "SSH_ASKPASS_PROMPT",
    "VELA_ASKPASS_APP",
    "VELA_ASKPASS_SOCK",
    "VELA_ASKPASS_TOKEN",
];

pub(crate) fn command(
    spec: &ConnectionSpec,
    directory: &Path,
    mode: &[&str],
    remote: &[&str],
) -> Command {
    let mut cmd = Command::new("/usr/bin/ssh");
    cmd.args(spec.argv(directory, mode, remote))
        .stdin(Stdio::null())
        .env("LC_ALL", "C")
        .kill_on_drop(true);
    for key in ASKPASS_ENV {
        cmd.env_remove(key);
    }
    cmd
}

/// `ssh` process for a non-interactive command reusing an existing master.
/// The local agent is removed from the environment too: with `ForwardAgent=no`
/// the remote must never receive `SSH_AUTH_SOCK`.
pub(crate) fn exec_process(spec: &ConnectionSpec, control_dir: &Path, remote: &str) -> Command {
    let mut cmd = Command::new("/usr/bin/ssh");
    cmd.args(spec.exec_command(control_dir, remote))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("LC_ALL", "C")
        .env_remove("SSH_ASKPASS_PROMPT")
        .env_remove("SSH_AUTH_SOCK")
        .kill_on_drop(true);
    for key in ASKPASS_ENV {
        cmd.env_remove(key);
    }
    cmd
}

pub(crate) async fn identities(spec: &ConnectionSpec) -> Result<Vec<PathBuf>, Error> {
    let output = timeout(
        CONNECT_TIMEOUT,
        command(spec, &control_dir()?, &["-G"], &[]).output(),
    )
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "ssh -G timed out"))??;
    if !output.status.success() {
        return Err(Error::ssh(
            output.status,
            String::from_utf8_lossy(&output.stderr).into(),
        ));
    }
    use std::os::unix::ffi::OsStringExt;
    Ok(output
        .stdout
        .split(|&byte| byte == b'\n')
        .filter_map(|line| line.strip_prefix(b"identityfile "))
        .map(|path| PathBuf::from(OsString::from_vec(path.to_vec())))
        .collect())
}

pub(crate) struct Process {
    pub(crate) child: Child,
    stderr: JoinHandle<io::Result<Vec<u8>>>,
}

impl Process {
    pub(crate) fn spawn(command: &mut Command) -> io::Result<Self> {
        // The SSH children are spawned from the `vela-network` thread, which
        // lives for the whole session. A dead thread must also kill its child.
        #[cfg(target_os = "linux")]
        unsafe {
            command.pre_exec(|| {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command.stderr(Stdio::piped()).spawn()?;
        let mut stderr = child.stderr.take().expect("piped stderr");
        let stderr = tokio::spawn(async move {
            const STDERR_LIMIT: usize = 64 * 1024;
            let mut bytes = std::collections::VecDeque::new();
            let mut buffer = [0; 4096];
            loop {
                let count = stderr.read(&mut buffer).await?;
                if count == 0 {
                    return Ok(Vec::from(bytes));
                }
                let overflow = (bytes.len() + count).saturating_sub(STDERR_LIMIT);
                bytes.drain(..overflow);
                bytes.extend(&buffer[..count]);
            }
        });
        Ok(Self { child, stderr })
    }

    pub(crate) async fn stderr(&mut self) -> String {
        match timeout(EXIT_TIMEOUT, &mut self.stderr).await {
            Ok(Ok(Ok(bytes))) => String::from_utf8_lossy(&bytes).into(),
            _ => String::new(),
        }
    }

    pub(crate) async fn stop(&mut self) -> io::Result<ExitStatus> {
        let _ = self.child.start_kill();
        self.child.wait().await
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.stderr.abort();
    }
}

/// Reads the expanded ControlPath from `ssh -G` output. `-G` reports the
/// effective configuration as stable `key value` lines, unlike the localized
/// prose of a failed `-O check`, so it is used to find the `%C` socket.
fn control_path_from_g(output: &[u8]) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    output
        .split(|&byte| byte == b'\n')
        .find_map(|line| line.strip_prefix(b"controlpath "))
        .map(|path| PathBuf::from(OsString::from_vec(path.trim_ascii().to_vec())))
        .filter(|path| !path.as_os_str().is_empty())
}

fn master_pid(output: &[u8]) -> Option<u32> {
    String::from_utf8_lossy(output).lines().find_map(|line| {
        line.trim()
            .strip_prefix("Master running (pid=")?
            .strip_suffix(')')?
            .parse()
            .ok()
    })
}

/// A master is an orphan unless its parent is a live process named `vela`;
/// in that case a second application instance owns the socket.
fn is_orphan(parent_comm: Option<&str>) -> bool {
    parent_comm.and_then(|comm| comm.rsplit('/').next()) != Some("vela")
}

/// Removes a socket left by a killed master. Returns the effective path even
/// when nothing needed removing, so the session can wait for orphan cleanup.
async fn clear_stale_socket(spec: &ConnectionSpec, directory: &Path) -> Option<PathBuf> {
    if control_sockets(directory, spec.control_prefix().as_deref())
        .is_ok_and(|paths| paths.is_empty())
    {
        return None;
    }
    let path = effective_control_path(spec, directory).await;
    if socket_missing(path.as_deref()) {
        return path;
    }
    let answers = timeout(
        EXIT_TIMEOUT,
        command(spec, directory, &["-O", "check"], &[]).output(),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .is_some_and(|output| output.status.success());
    if !answers
        && let Some(path) = &path
        && path.exists()
    {
        let _ = fs::remove_file(path);
    }
    path
}

async fn effective_control_path(spec: &ConnectionSpec, directory: &Path) -> Option<PathBuf> {
    timeout(
        CONNECT_TIMEOUT,
        command(spec, directory, &["-G"], &[]).output(),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .filter(|output| output.status.success())
    .and_then(|output| control_path_from_g(&output.stdout))
}

fn control_sockets(directory: &Path, prefix: Option<&str>) -> io::Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(hash) = name
            .to_str()
            .and_then(|name| name.strip_prefix(prefix.unwrap_or("")))
        else {
            continue;
        };
        if hash.len() == 40
            && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
            && entry.file_type()?.is_socket()
        {
            paths.push(entry.path());
        }
    }
    Ok(paths)
}

const MUX_HELLO: u32 = 1;
const MUX_VERSION: u32 = 4;
const MUX_ALIVE_CHECK: u32 = 0x10000004;
const MUX_ALIVE: u32 = 0x80000005;
const MUX_TERMINATE: u32 = 0x10000006;
const MUX_OK: u32 = 0x80000001;

struct Mux(UnixStream);

impl Mux {
    async fn connect(path: &Path) -> io::Result<Self> {
        let mut mux = Self(UnixStream::connect(path).await?);
        mux.send(MUX_HELLO, MUX_VERSION).await?;
        let mut reply = [0u8; 8];
        let length = mux.0.read_u32().await?;
        if !(8..=4096).contains(&length) {
            return Err(Self::invalid());
        }
        mux.0.read_exact(&mut reply).await?;
        if reply[..4] != MUX_HELLO.to_be_bytes() || reply[4..] != MUX_VERSION.to_be_bytes() {
            return Err(Self::invalid());
        }
        let mut extensions = [0; 4096 - 8];
        mux.0
            .read_exact(&mut extensions[..length as usize - 8])
            .await?;
        Ok(mux)
    }

    async fn send(&mut self, message: u32, argument: u32) -> io::Result<()> {
        let mut packet = [0u8; 12];
        packet[..4].copy_from_slice(&8u32.to_be_bytes());
        packet[4..8].copy_from_slice(&message.to_be_bytes());
        packet[8..].copy_from_slice(&argument.to_be_bytes());
        self.0.write_all(&packet).await
    }

    async fn reply(&mut self, length: u32, message: u32, request: u32) -> io::Result<()> {
        if self.0.read_u32().await? != length
            || self.0.read_u32().await? != message
            || self.0.read_u32().await? != request
        {
            return Err(Self::invalid());
        }
        Ok(())
    }

    async fn alive(&mut self) -> io::Result<u32> {
        self.send(MUX_ALIVE_CHECK, 0).await?;
        self.reply(12, MUX_ALIVE, 0).await?;
        self.0.read_u32().await
    }

    async fn terminate(&mut self) -> io::Result<()> {
        self.send(MUX_TERMINATE, 1).await?;
        self.reply(8, MUX_OK, 1).await
    }

    fn invalid() -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, "Unexpected OpenSSH mux reply")
    }
}

fn socket_missing(path: Option<&Path>) -> bool {
    path.is_some_and(|path| {
        fs::symlink_metadata(path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    })
}

#[cfg(target_os = "linux")]
async fn parent_comm(pid: u32) -> Option<String> {
    let stat = fs::read(format!("/proc/{pid}/stat")).ok()?;
    // The kernel places the process name in parentheses. It can itself
    // contain parentheses, spaces, or bytes that are not UTF-8.
    let end = stat.iter().rposition(|&byte| byte == b')')?;
    let fields = std::str::from_utf8(&stat[end + 1..]).ok()?;
    let parent: u32 = fields.split_ascii_whitespace().nth(1)?.parse().ok()?;
    let comm = fs::read(format!("/proc/{parent}/comm")).ok()?;
    let comm = String::from_utf8_lossy(&comm).trim().to_owned();
    (!comm.is_empty()).then_some(comm)
}

#[cfg(not(target_os = "linux"))]
async fn parent_comm(pid: u32) -> Option<String> {
    let output = timeout(
        EXIT_TIMEOUT,
        tokio::process::Command::new("ps")
            .args(["-o", "ppid=", "-p", &pid.to_string()])
            .output(),
    )
    .await
    .ok()
    .and_then(Result::ok)?;
    let ppid = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if ppid.is_empty() || !ppid.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let output = timeout(
        EXIT_TIMEOUT,
        tokio::process::Command::new("ps")
            .args(["-o", "comm=", "-p", &ppid])
            .output(),
    )
    .await
    .ok()
    .and_then(Result::ok)?;
    if !output.status.success() {
        return None;
    }
    let comm = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!comm.is_empty()).then_some(comm)
}

pub(crate) struct Master {
    pub(crate) spec: ConnectionSpec,
    pub(crate) control_dir: PathBuf,
    process: Process,
    control_path: Option<PathBuf>,
}

const MASTER_ARGS: [&str; 6] = [
    "-M",
    "-N",
    "-o",
    "ControlMaster=yes",
    "-o",
    "ControlPersist=no",
];

fn spawn_master(
    spec: &ConnectionSpec,
    directory: &Path,
    askpass: &askpass::Server,
) -> io::Result<Process> {
    let mut cmd = command(spec, directory, &MASTER_ARGS, &[]);
    askpass.configure(&mut cmd);
    Process::spawn(cmd.stdout(Stdio::null()))
}

impl Master {
    pub(crate) async fn connect(
        spec: ConnectionSpec,
        askpass: askpass::Server,
        readiness_timeout: Duration,
        stopping: &async_channel::Receiver<()>,
        cancel: &async_channel::Receiver<()>,
    ) -> Result<Self, Error> {
        let control_dir = askpass.directory().to_owned();
        // Include the profile prefix and OpenSSH's temporary suffix in the
        // macOS sockaddr_un limit (103 bytes before the terminating NUL).
        if let Some(prefix) = spec.control_prefix()
            && control_dir.join(prefix).as_os_str().len() + 40 + 17 > 103
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "SSH ControlPath is too long for the temporary Unix socket",
            )
            .into());
        }
        let control_path = tokio::select! {
            biased;
            _ = stopping.recv() => return Err(Error::Cancelled),
            _ = cancel.recv() => return Err(Error::Cancelled),
            path = clear_stale_socket(&spec, &control_dir) => path,
        };
        if cancel.is_closed() {
            return Err(Error::Cancelled);
        }
        let process = spawn_master(&spec, &control_dir, &askpass)?;
        let mut master = Self {
            spec,
            control_dir,
            process,
            control_path,
        };
        let timer = askpass.readiness_timer(readiness_timeout);
        let result = tokio::select! {
            biased;
            _ = stopping.recv() => Some(Err(Error::Cancelled)),
            _ = cancel.recv() => Some(Err(Error::Cancelled)),
            result = master.wait_until_ready(&askpass) => Some(result),
            _ = timer => None,
        };
        drop(askpass);
        if matches!(result, Some(Ok(()))) {
            return Ok(master);
        }
        let _ = master.disconnect().await;
        match result {
            Some(result) => result.map(|()| master),
            None => Err(Error::ConnectFailed {
                status: None,
                stderr: format!(
                    "Timed out waiting for SSH master\n{}",
                    master.process.stderr().await
                ),
            }),
        }
    }

    async fn wait_until_ready(&mut self, askpass: &askpass::Server) -> Result<(), Error> {
        // Check an existing socket before trusting it. An owned master must be the
        // process listening, even if another client connected to the same host.
        let mut retried = false;
        let mut delay = Duration::from_millis(2);
        let prefix = self.spec.control_prefix();
        loop {
            if let Some(status) = self.process.child.try_wait()? {
                return Err(Error::ssh(status, self.process.stderr().await));
            }
            if self.control_path.is_none() {
                match control_sockets(&self.control_dir, prefix.as_deref()) {
                    Ok(paths) if paths.is_empty() => {}
                    Ok(paths) if paths.len() == 1 => {
                        let path = &paths[0];
                        if let Ok(Ok(pid)) = timeout(EXIT_TIMEOUT, async {
                            Mux::connect(path).await?.alive().await
                        })
                        .await
                            && Some(pid) == self.process.child.id()
                        {
                            self.control_path = Some(path.clone());
                            return Ok(());
                        }
                        self.control_path =
                            effective_control_path(&self.spec, &self.control_dir).await;
                    }
                    _ => {
                        self.control_path =
                            effective_control_path(&self.spec, &self.control_dir).await;
                    }
                }
            }
            if self.control_path.is_none() || socket_missing(self.control_path.as_deref()) {
                sleep(delay).await;
                delay = Duration::from_millis(match delay.as_millis() {
                    2 => 5,
                    5 => 15,
                    _ => 50,
                });
                continue;
            }
            let (running, other_master) = self.check_master().await?;
            if running {
                if other_master.is_some() && other_master == self.process.child.id() {
                    return Ok(());
                }
                let orphan = !retried
                    && match other_master {
                        Some(pid) => is_orphan(parent_comm(pid).await.as_deref()),
                        None => false,
                    };
                if orphan {
                    // A previous instance was killed without unlinking its
                    // socket. Ask that master to exit, then reclaim the path.
                    if let Some(pid) = other_master {
                        self.request_exit(pid).await;
                    }
                    if let Some(path) = &self.control_path {
                        let deadline = Instant::now() + EXIT_TIMEOUT;
                        while fs::metadata(path).is_ok() && Instant::now() < deadline {
                            sleep(POLL_INTERVAL).await;
                        }
                    }
                    let _ = self.process.stop().await;
                    self.process = spawn_master(&self.spec, &self.control_dir, askpass)?;
                    retried = true;
                    delay = Duration::from_millis(2);
                    continue;
                }
                return Err(Error::ConnectFailed {
                    status: None,
                    stderr: "The SSH control socket belongs to another process".into(),
                });
            }
            sleep(POLL_INTERVAL).await;
        }
    }

    fn control(&self, operation: &str) -> Command {
        command(&self.spec, &self.control_dir, &["-O", operation], &[])
    }

    async fn check_master(&self) -> io::Result<(bool, Option<u32>)> {
        if let Some(path) = &self.control_path
            && let Ok(Ok(pid)) = timeout(EXIT_TIMEOUT, async {
                Mux::connect(path).await?.alive().await
            })
            .await
        {
            return Ok((true, Some(pid)));
        }
        let output = self.control("check").output().await?;
        Ok((output.status.success(), master_pid(&output.stderr)))
    }

    async fn request_exit(&self, pid: u32) -> bool {
        if let Some(path) = &self.control_path
            && let Ok(Ok(sent)) = timeout(EXIT_TIMEOUT, async {
                let mut mux = Mux::connect(path).await?;
                if mux.alive().await? != pid {
                    return Ok(false);
                }
                mux.terminate().await?;
                Ok::<_, io::Error>(true)
            })
            .await
        {
            return sent;
        }
        if let Ok(Ok(output)) = timeout(EXIT_TIMEOUT, self.control("check").output()).await
            && output.status.success()
            && master_pid(&output.stderr) == Some(pid)
        {
            let _ = timeout(EXIT_TIMEOUT, self.control("exit").output()).await;
            return true;
        }
        false
    }

    pub(crate) async fn disconnect(&mut self) -> io::Result<()> {
        if let Some(pid) = self.process.child.id() {
            // A failed startup may have found another master's socket.
            if self.request_exit(pid).await
                && let Ok(result) = timeout(EXIT_TIMEOUT, self.process.child.wait()).await
            {
                result?;
                return Ok(());
            }
            // Let OpenSSH unlink its socket even if the mux exit request failed.
            // SAFETY: the child PID remains ours until we reap it below.
            unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
            if let Ok(result) = timeout(EXIT_TIMEOUT, self.process.child.wait()).await {
                result?;
                return Ok(());
            }
            self.process.stop().await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn mux_reports_pid_and_terminates_on_the_same_connection() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("mux");
        let server = tokio::net::UnixListener::bind(&path).unwrap();
        let client = async {
            let mut mux = Mux::connect(&path).await.unwrap();
            assert_eq!(mux.alive().await.unwrap(), 12345);
            mux.terminate().await.unwrap();
        };
        let master = async {
            let (mut socket, _) = server.accept().await.unwrap();
            let mut request = [0; 12];
            socket.read_exact(&mut request).await.unwrap();
            assert_eq!(request, [0, 0, 0, 8, 0, 0, 0, 1, 0, 0, 0, 4]);
            socket.write_all(&request).await.unwrap();

            socket.read_exact(&mut request).await.unwrap();
            assert_eq!(request, [0, 0, 0, 8, 0x10, 0, 0, 4, 0, 0, 0, 0]);
            socket
                .write_all(&[0, 0, 0, 12, 0x80, 0, 0, 5, 0, 0, 0, 0, 0, 0, 0x30, 0x39])
                .await
                .unwrap();

            socket.read_exact(&mut request).await.unwrap();
            assert_eq!(request, [0, 0, 0, 8, 0x10, 0, 0, 6, 0, 0, 0, 1]);
            socket
                .write_all(&[0, 0, 0, 8, 0x80, 0, 0, 1, 0, 0, 0, 1])
                .await
                .unwrap();
        };
        timeout(Duration::from_secs(2), async {
            tokio::join!(client, master)
        })
        .await
        .unwrap();
    }
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn agent_argv() {
        let spec = ConnectionSpec {
            host: "test.example".into(),
            port: 2222,
            user: "tester".into(),
            auth: Auth::Agent {
                identity_pub: "/tmp/identity.pub".into(),
                agent_socket: Some("/tmp/agent.sock".into()),
            },
            display_name: None,
            server_id: None,
            ssh_config: Some("/tmp/config".into()),
            known_hosts: Some("/tmp/test hosts".into()),
        };
        assert_eq!(
            spec.argv(
                Path::new("/tmp/vela-1"),
                &[
                    "-M",
                    "-N",
                    "-o",
                    "ControlMaster=yes",
                    "-o",
                    "ControlPersist=no"
                ],
                &[]
            ),
            [
                "-M",
                "-N",
                "-o",
                "ControlMaster=yes",
                "-o",
                "ControlPersist=no",
                "-F",
                "/tmp/config",
                "-o",
                "UserKnownHostsFile=\"/tmp/test hosts\"",
                "-o",
                "IdentitiesOnly=yes",
                "-o",
                "PasswordAuthentication=no",
                "-o",
                "KbdInteractiveAuthentication=no",
                "-o",
                "IdentityFile=/tmp/identity.pub",
                "-o",
                "IdentityAgent=/tmp/agent.sock",
                "-o",
                "ControlPath=/tmp/vela-1/%C",
                "-o",
                "StrictHostKeyChecking=ask",
                "-o",
                "ServerAliveInterval=15",
                "-o",
                "ServerAliveCountMax=3",
                "-p",
                "2222",
                "--",
                "tester@test.example",
            ]
        );
    }

    #[test]
    fn terminal_argv_reuses_the_master_connection() {
        let spec = ConnectionSpec::new("host".into(), 2200, "user".into(), Auth::Password);
        assert_eq!(
            spec.terminal_command(Path::new("/tmp/vela-1"), "cd '/srv' && './a.sh'"),
            [
                "-o",
                "ControlMaster=no",
                "-o",
                "BatchMode=yes",
                "-t",
                "-o",
                "PreferredAuthentications=password,keyboard-interactive",
                "-o",
                "PubkeyAuthentication=no",
                "-o",
                "ControlPath=/tmp/vela-1/%C",
                "-o",
                "StrictHostKeyChecking=ask",
                "-o",
                "ServerAliveInterval=15",
                "-o",
                "ServerAliveCountMax=3",
                "-p",
                "2200",
                "--",
                "user@host",
                "cd '/srv' && './a.sh'",
            ]
        );
    }

    #[test]
    fn shell_words_round_trip_in_available_login_shells() {
        for shell in ["sh", "bash", "zsh", "fish", "csh", "tcsh"] {
            for value in [
                "",
                "a b",
                "it's ñ",
                r"\",
                r"\'",
                r"\\'",
                "-flag",
                "$!?!*; &|<> ` \" () {} [] # ~",
            ] {
                let output = std::process::Command::new(shell)
                    .args(["-c", &format!("/usr/bin/printf %s {}", shell_quote(value))])
                    .output();
                let output = match output {
                    Err(error) if error.kind() == io::ErrorKind::NotFound && shell != "sh" => break,
                    other => other.unwrap(),
                };
                assert!(output.status.success(), "{shell}: {:?}", output.stderr);
                assert_eq!(output.stdout, value.as_bytes(), "{shell}");
            }
        }
    }

    #[test]
    fn shell_command_inputs_reject_control_characters() {
        for control in ['\n', '\r', '\0'] {
            let path = format!("a{control}b");
            let startup = terminal_start_command(&path);
            assert!(!startup.contains("cd"));
            assert!(!startup.contains(control));
            for (directory, name) in [(&*path, "script"), ("/srv", &*path)] {
                assert_eq!(
                    run_script_command(directory, name, false)
                        .unwrap_err()
                        .kind(),
                    io::ErrorKind::InvalidInput,
                );
            }
        }
    }

    #[test]
    fn a_run_script_command_handles_option_like_paths_and_filenames() {
        let dir = tempfile::tempdir().unwrap();
        let folder = "-folder";
        let filename = r"-it\'s & ñ";
        fs::create_dir(dir.path().join(folder)).unwrap();
        let file = dir.path().join(folder).join(filename);
        fs::write(&file, "#!/bin/sh\nprintf 'ran script'").unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
        for executable in [false, true] {
            let command = run_script_command(folder, filename, executable).unwrap();
            let output = std::process::Command::new("sh")
                .current_dir(dir.path())
                .env("SHELL", "true")
                .args(["-c", &command])
                .output()
                .unwrap();
            assert!(output.status.success(), "{:?}", output.stderr);
            assert_eq!(output.stdout, b"ran script");
        }
    }

    #[test]
    fn control_and_subsystem_commands_clear_inherited_askpass() {
        let spec = ConnectionSpec::new("host".into(), 22, "user".into(), Auth::Password);
        for mode in [&["-O", "check"][..], &["-O", "exit"], &["-s"]] {
            let ssh = command(&spec, Path::new("/tmp"), mode, &[]);
            let changes: std::collections::HashMap<_, _> = ssh.as_std().get_envs().collect();
            for key in ASKPASS_ENV {
                assert_eq!(changes.get(std::ffi::OsStr::new(key)), Some(&None));
            }
        }
    }

    #[test]
    fn password_argv() {
        let spec = ConnectionSpec::new("host".into(), 22, "user".into(), Auth::Password);
        assert_eq!(
            spec.argv(
                Path::new("/tmp/vela-1"),
                &["-o", "ControlMaster=no", "-s"],
                &["sftp"]
            ),
            [
                "-o",
                "ControlMaster=no",
                "-s",
                "-o",
                "PreferredAuthentications=password,keyboard-interactive",
                "-o",
                "PubkeyAuthentication=no",
                "-o",
                "ControlPath=/tmp/vela-1/%C",
                "-o",
                "StrictHostKeyChecking=ask",
                "-o",
                "ServerAliveInterval=15",
                "-o",
                "ServerAliveCountMax=3",
                "-p",
                "22",
                "--",
                "user@host",
                "sftp",
            ]
        );
    }

    #[test]
    fn control_dir_validation() {
        let temp = tempfile::Builder::new()
            .prefix("vela-unit-")
            .tempdir_in("/tmp")
            .unwrap();
        let directory = temp.path().join("directory");
        DirBuilder::new().mode(0o700).create(&directory).unwrap();
        let uid = fs::metadata(&directory).unwrap().uid();
        assert!(validate_control_dir(&directory, uid).is_ok());
        assert!(validate_control_dir(&directory, uid + 1).is_err());

        let alias = temp.path().join("symlink");
        symlink(&directory, &alias).unwrap();
        assert!(validate_control_dir(&alias, uid).is_err());
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(validate_control_dir(&directory, uid).is_err());
    }

    #[test]
    fn control_path_is_read_from_ssh_g_output() {
        let output =
            b"host test\nuser tester\ncontrolpath /tmp/vela-1000/0123456789abcdef\nport 22\n";
        assert_eq!(
            control_path_from_g(output),
            Some(PathBuf::from("/tmp/vela-1000/0123456789abcdef"))
        );
        assert_eq!(control_path_from_g(b"host test\n"), None);
        assert_eq!(control_path_from_g(b"controlpath \n"), None);
    }

    #[test]
    fn master_pid_is_parsed_from_check_output() {
        assert_eq!(master_pid(b"Master running (pid=1234)\n"), Some(1234));
        assert_eq!(
            master_pid(b"Control socket connect(/tmp/x): No such file\n"),
            None
        );
        assert_eq!(master_pid(b""), None);
    }

    #[test]
    fn orphan_decision_requires_a_live_vela_parent() {
        assert!(is_orphan(None));
        assert!(!is_orphan(Some("vela")));
        assert!(!is_orphan(Some(
            "/Applications/vela.app/Contents/MacOS/vela"
        )));
        assert!(is_orphan(Some("zsh")));
        assert!(is_orphan(Some("vela ")));
    }

    #[test]
    fn control_path_maximum_counts_bytes() {
        assert!(check_control_path(Path::new(&format!("/a{}", "ñ".repeat(20)))).is_ok());
        assert!(check_control_path(Path::new(&format!("/a{}b", "ñ".repeat(20)))).is_err());
    }

    #[test]
    fn exec_command_reuses_master_without_agent_or_tty() {
        let spec = ConnectionSpec::new("host".into(), 2200, "user".into(), Auth::Password);
        let args = spec.exec_command(Path::new("/tmp/vela-1"), "pwd");
        for flag in [
            "-o",
            "ControlMaster=no",
            "-o",
            "BatchMode=yes",
            "-o",
            "ForwardAgent=no",
            "-o",
            "ClearAllForwardings=yes",
            "-T",
            "-o",
            "ControlPath=/tmp/vela-1/%C",
        ] {
            assert!(args.iter().any(|arg| arg == flag), "missing {flag}");
        }
        assert_eq!(args.last().unwrap(), "pwd");
        assert!(!args.iter().any(|arg| arg == "-t"));
    }

    #[test]
    fn exec_command_quotes_the_working_directory() {
        assert_eq!(exec_remote_command("ls", None), "ls");
        assert_eq!(
            exec_remote_command("ls", Some("/srv/it's ñ")),
            "cd '/srv/it'\\''s ñ' && ls"
        );
    }
}
