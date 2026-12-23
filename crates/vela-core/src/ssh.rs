use std::{
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    time::Duration,
};

#[cfg(unix)]
use std::{
    fs::DirBuilder,
    os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt},
    time::Instant,
};

#[cfg(unix)]
use sha2::{Digest, Sha256};
#[cfg(unix)]
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    time::sleep,
};
use tokio::{
    process::{Child, Command},
    sync::watch,
    task::JoinHandle,
    time::timeout,
};

use crate::{
    Error, askpass,
    kex::{self, KexInfo},
};

pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
#[cfg(unix)]
const POLL_INTERVAL: Duration = Duration::from_millis(15);
pub(crate) const EXIT_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a ready connection may take to hand over its key exchange report.
const KEX_WAIT: Duration = Duration::from_millis(500);

/// Hard limit on how long a non-interactive command may run.
pub const MAX_EXEC_TIMEOUT: Duration = Duration::from_secs(300);
/// Captured output per stream when no other limit is given.
pub const DEFAULT_MAX_EXEC_OUTPUT: usize = 64 * 1024;

/// Options of a non-interactive remote command run over an active session's
/// `ControlPath`.
#[derive(Clone, Debug)]
pub struct ExecOptions {
    /// Remote working directory. It goes through [`shell_quote`] before being
    /// prepended to the command, never concatenated unescaped.
    pub cwd: Option<String>,
    pub timeout: Duration,
    /// Hard limit of bytes kept per stream (stdout and stderr separately).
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

/// The result of a non-interactive remote command.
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
    /// The host is an alias of the user's SSH configuration, which decides the
    /// keys, the agent and the jumps. `user` and `port` are what it said when
    /// the server was added: only a server that has others passes its own.
    SshConfig {
        user: String,
        port: u16,
    },
}

impl Auth {
    /// The `IdentityFile` passed to ssh for this auth: the private key next to a
    /// chosen `.pub`, otherwise the stored path itself (agent-only keys).
    pub fn identity_file(&self) -> Option<PathBuf> {
        match self {
            Self::Agent { identity_pub, .. } => {
                Some(private_identity(identity_pub).unwrap_or_else(|| identity_pub.clone()))
            }
            Self::Password | Self::SshConfig { .. } => None,
        }
    }
}

/// The private key behind a stored identity. A path without `.pub` is the
/// private key itself; for `<key>.pub` it is `<key>` when that file exists.
/// None means only an agent can hold the private key.
///
/// ssh loads the private key from the `IdentityFile` path as given, so a
/// `.pub` path can offer the key through an agent but never sign without one.
pub(crate) fn private_identity(identity_pub: &Path) -> Option<PathBuf> {
    if identity_pub.extension().is_none_or(|ext| ext != "pub") {
        return Some(identity_pub.to_path_buf());
    }
    let sibling = identity_pub.with_extension("");
    sibling.is_file().then_some(sibling)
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
            Auth::Agent { agent_socket, .. } => {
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
                if let Some(identity) = self.auth.identity_file() {
                    args.extend(["-o".into(), option_path("IdentityFile", &identity)]);
                }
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
            // Vela runs its own commands, and a forced terminal would break
            // SFTP. `-t` comes before, so it still gets one.
            Auth::SshConfig { .. } => {
                args.extend(["-o", "RemoteCommand=none", "-o", "RequestTTY=no"].map(OsString::from))
            }
        }
        // Profiles may use different credentials or folders on the same SSH
        // endpoint, and two Vela windows may use the same profile. Keep their
        // masters independent even when OpenSSH's %C matches.
        #[cfg(unix)]
        {
            let control = self.control_prefix().map_or_else(
                || control_dir.join("%C"),
                |prefix| control_dir.join(format!("{prefix}%C")),
            );
            args.extend(["-o".into(), option_path("ControlPath", &control)]);
        }
        // Win32-OpenSSH has no reliable connection multiplexing.
        #[cfg(windows)]
        let _ = control_dir;
        args.extend(
            [
                "-o",
                "StrictHostKeyChecking=ask",
                "-o",
                "ServerAliveInterval=15",
                "-o",
                "ServerAliveCountMax=3",
            ]
            .map(OsString::from),
        );
        let (own_user, own_port) = match &self.auth {
            Auth::SshConfig { user, port } => (*user != self.user, *port != self.port),
            _ => (true, true),
        };
        if own_port {
            args.extend(["-p".into(), self.port.to_string().into()]);
        }
        args.push("--".into());
        args.push(if own_user {
            format!("{}@{}", self.user, self.host).into()
        } else {
            self.host.clone().into()
        });
        args.extend(remote.iter().map(OsString::from));
        args
    }

    /// Names this process's sockets for the profile: the profile, then the PID.
    /// Its 17 bytes are all that fits beside `%C` in a macOS socket path.
    #[cfg(unix)]
    fn control_prefix(&self) -> Option<String> {
        self.profile_prefix()
            .map(|profile| format!("{profile}{:08x}_", std::process::id()))
    }

    #[cfg(unix)]
    fn profile_prefix(&self) -> Option<String> {
        self.server_id.as_ref().map(|id| {
            let digest = Sha256::digest(id.as_bytes());
            let prefix = u32::from_be_bytes(digest[..4].try_into().expect("4 digest bytes"));
            format!("{prefix:08x}")
        })
    }
}

impl ConnectionSpec {
    #[cfg(windows)]
    pub fn exec_command(&self, control_dir: &Path, remote_command: &str) -> Vec<OsString> {
        let mut options = vec![
            "-o",
            "ForwardAgent=no",
            "-o",
            "ClearAllForwardings=yes",
            "-o",
            "StrictHostKeyChecking=yes",
            "-T",
        ];
        if matches!(
            askpass::AuthContext::from(&self.auth),
            askpass::AuthContext::Agent
        ) {
            options.extend(["-o", "BatchMode=yes"]);
        }
        self.argv(control_dir, &options, &[remote_command])
    }

    /// Arguments for an interactive `ssh` that rides on the session's master
    /// connection through the same `ControlPath` as the SFTP channel, so it
    /// needs no new authentication. `remote_command` runs in a terminal.
    #[cfg(unix)]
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
    /// Needs the master connection, which Windows does not have.
    #[cfg(unix)]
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

    /// Arguments for an interactive `ssh.exe` with its own connection. Without
    /// multiplexing it authenticates again: prompts go to the session's
    /// askpass server, which answers a password from its cache. Only an
    /// agent-only login keeps `BatchMode`, since it never needs a prompt.
    #[cfg(windows)]
    pub fn terminal_command(&self, control_dir: &Path, remote_command: &str) -> Vec<OsString> {
        let mode: &[&str] = match askpass::AuthContext::from(&self.auth) {
            askpass::AuthContext::Agent => &["-o", "BatchMode=yes", "-t"],
            _ => &["-t"],
        };
        self.argv(control_dir, mode, &[remote_command])
    }
}

/// Builds the remote command, prepending an escaped `cd` when there is a `cwd`.
pub fn exec_remote_command(command: &str, cwd: Option<&str>) -> String {
    match cwd {
        Some(directory) => format!("cd {} && {command}", shell_quote(directory)),
        None => command.to_owned(),
    }
}

/// An interactive `ssh` for a terminal: the program, its arguments and the
/// variables to add to its environment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalCommand {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub env: Vec<(String, String)>,
}

/// The system OpenSSH client. Windows uses the copy in `System32\OpenSSH`.
pub fn ssh_program() -> PathBuf {
    #[cfg(unix)]
    {
        PathBuf::from("/usr/bin/ssh")
    }
    #[cfg(windows)]
    {
        crate::platform::system_tool(r"OpenSSH\ssh.exe")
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

/// Like `terminal_start_command`, for a folder the user chose explicitly:
/// a folder the shell can't receive is an error instead of a silent fallback
/// to the login directory.
pub fn terminal_here_command(directory: &str) -> io::Result<String> {
    if !valid_shell_path(directory) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "The folder name contains a newline, carriage return, or NUL.",
        ));
    }
    Ok(terminal_start_command(directory))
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
        #[cfg(unix)]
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
        }
        // The same escapes on UTF-16, which keeps unpaired surrogates intact.
        #[cfg(windows)]
        {
            use std::os::windows::ffi::{OsStrExt, OsStringExt};
            let (quote, backslash) = (u16::from(b'"'), u16::from(b'\\'));
            let mut quoted = vec![quote];
            for unit in path.as_os_str().encode_wide() {
                if unit == quote || unit == backslash {
                    quoted.push(backslash);
                }
                quoted.push(unit);
            }
            quoted.push(quote);
            option.push(OsString::from_wide(&quoted));
        }
    } else {
        option.push(path);
    }
    option
}

#[cfg(unix)]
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

/// A folder for Vela's temporary SSH files inside the per-user `%TEMP%`.
#[cfg(windows)]
pub(crate) fn control_dir() -> io::Result<PathBuf> {
    let path = std::env::temp_dir().join("vela");
    fs::create_dir_all(&path)?;
    if !fs::symlink_metadata(&path)?.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} must be a directory", path.display()),
        ));
    }
    Ok(path)
}

#[cfg(unix)]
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

#[cfg(unix)]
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

#[cfg(unix)]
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
#[cfg(unix)]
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

/// The agent pipe that Bitwarden Desktop and the OpenSSH Authentication
/// Agent service share on Windows, when one of them is serving it.
#[cfg(windows)]
pub fn bitwarden_agent_sockets() -> Vec<PathBuf> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn WaitNamedPipeW(name: *const u16, timeout: u32) -> i32;
    }
    const ERROR_SEM_TIMEOUT: i32 = 121;
    use std::os::windows::ffi::OsStrExt;
    let pipe = PathBuf::from(crate::agent::DEFAULT_WINDOWS_PIPE);
    let name: Vec<u16> = pipe.as_os_str().encode_wide().chain([0]).collect();
    // A pipe whose instances are all busy still exists. Waiting doesn't connect.
    // SAFETY: `name` is NUL-terminated and outlives the call.
    let available = unsafe { WaitNamedPipeW(name.as_ptr(), 1) } != 0
        || io::Error::last_os_error().raw_os_error() == Some(ERROR_SEM_TIMEOUT);
    if available { vec![pipe] } else { Vec::new() }
}

pub(crate) const ASKPASS_ENV: &[&str] = &[
    "SSH_ASKPASS",
    "SSH_ASKPASS_REQUIRE",
    "SSH_ASKPASS_PROMPT",
    "VELA_ASKPASS_APP",
    "VELA_ASKPASS_SOCK",
    "VELA_ASKPASS_TOKEN",
    "VELA_ASKPASS_ADDR",
    askpass::MODE_ENV,
];

pub(crate) fn command(
    spec: &ConnectionSpec,
    directory: &Path,
    mode: &[&str],
    remote: &[&str],
) -> Command {
    let mut cmd = Command::new(ssh_program());
    cmd.args(spec.argv(directory, mode, remote))
        .stdin(Stdio::null())
        .env("LC_ALL", "C")
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(crate::platform::CREATE_NO_WINDOW);
    for key in ASKPASS_ENV {
        cmd.env_remove(key);
    }
    cmd
}

/// `ssh` process for a non-interactive command reusing an existing master.
/// The local agent is removed from the environment too: with `ForwardAgent=no`
/// the remote must never receive `SSH_AUTH_SOCK`.
pub(crate) fn exec_process(
    spec: &ConnectionSpec,
    control_dir: &Path,
    remote: &str,
    #[cfg(windows)] channels: &askpass::Channels,
) -> io::Result<Command> {
    let mut cmd = Command::new(ssh_program());
    cmd.args(spec.exec_command(control_dir, remote))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("LC_ALL", "C")
        .env_remove("SSH_ASKPASS_PROMPT")
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.env_remove("SSH_AUTH_SOCK");
    for key in ASKPASS_ENV {
        cmd.env_remove(key);
    }
    #[cfg(windows)]
    {
        cmd.creation_flags(crate::platform::CREATE_NO_WINDOW);
        cmd.envs(channels.env_cached_only()?);
    }
    Ok(cmd)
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
    #[cfg(unix)]
    use std::os::unix::ffi::OsStringExt;
    Ok(output
        .stdout
        .split(|&byte| byte == b'\n')
        .filter_map(|line| line.strip_prefix(b"identityfile "))
        .map(|path| {
            #[cfg(unix)]
            let path = OsString::from_vec(path.to_vec());
            // Win32-OpenSSH prints UTF-8 and may end lines with CRLF.
            #[cfg(windows)]
            let path = OsString::from(String::from_utf8_lossy(path.trim_ascii_end()).into_owned());
            PathBuf::from(path)
        })
        .collect())
}

pub(crate) struct Process {
    pub(crate) child: Child,
    stderr: JoinHandle<io::Result<Vec<u8>>>,
    kex: watch::Receiver<Option<KexInfo>>,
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
        let stderr = child.stderr.take().expect("piped stderr");
        let (send, kex) = watch::channel(None);
        // Drained until EOF for the life of the process, so a chatty child
        // never blocks on a full pipe. Debug lines are parsed and dropped.
        let stderr = tokio::spawn(kex::read_stderr(stderr, child.id(), send));
        Ok(Self { child, stderr, kex })
    }

    pub(crate) async fn stderr(&mut self) -> String {
        match timeout(EXIT_TIMEOUT, &mut self.stderr).await {
            Ok(Ok(Ok(bytes))) => String::from_utf8_lossy(&bytes).into(),
            _ => String::new(),
        }
    }

    /// The key exchange this process reported, if it was started with
    /// [`kex::LOG_VERBOSE`]. The report precedes authentication, so it is
    /// already in the pipe once the connection is ready.
    pub(crate) async fn kex(&mut self) -> Option<KexInfo> {
        kex::negotiated(&mut self.kex, KEX_WAIT).await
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

#[cfg(unix)]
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

#[cfg(unix)]
fn master_pid(output: &[u8]) -> Option<u32> {
    String::from_utf8_lossy(output).lines().find_map(|line| {
        line.trim()
            .strip_prefix("Master running (pid=")?
            .strip_suffix(')')?
            .parse()
            .ok()
    })
}

#[cfg(unix)]
/// A master is an orphan unless its parent is a live process named `vela`,
/// which then still uses the socket.
fn is_orphan(parent_comm: Option<&str>) -> bool {
    parent_comm.and_then(|comm| comm.rsplit('/').next()) != Some("vela")
}

#[cfg(unix)]
/// Removes a socket left by a killed master. Returns the effective path even
/// when nothing needed removing, so the session can wait for orphan cleanup.
async fn clear_stale_socket(spec: &ConnectionSpec, directory: &Path) -> Option<PathBuf> {
    if let Some(profile) = spec.profile_prefix() {
        end_abandoned_masters(directory, &profile).await;
    }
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

#[cfg(unix)]
/// Ends the masters that a killed Vela left for this profile and removes their
/// sockets. Those of an instance that is still running are left alone.
async fn end_abandoned_masters(directory: &Path, profile: &str) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let abandoned = entry
            .file_name()
            .to_str()
            .and_then(|name| socket_owner(name, profile))
            .is_some_and(|pid| !process_exists(pid));
        if !abandoned || !entry.file_type().is_ok_and(|kind| kind.is_socket()) {
            continue;
        }
        let path = entry.path();
        let _ = timeout(EXIT_TIMEOUT, async {
            Mux::connect(&path).await?.terminate().await
        })
        .await;
        let _ = fs::remove_file(&path);
    }
}

#[cfg(unix)]
/// The PID in the name of a socket made with `control_prefix` for `profile`.
fn socket_owner(name: &str, profile: &str) -> Option<libc::pid_t> {
    let (pid, hash) = name.strip_prefix(profile)?.split_once('_')?;
    let hex =
        |text: &str, len| text.len() == len && text.bytes().all(|byte| byte.is_ascii_hexdigit());
    if !hex(pid, 8) || !hex(hash, 40) {
        return None;
    }
    let pid = libc::pid_t::try_from(u32::from_str_radix(pid, 16).ok()?).ok()?;
    (pid > 0).then_some(pid)
}

#[cfg(unix)]
fn process_exists(pid: libc::pid_t) -> bool {
    // SAFETY: signal 0 only checks whether the process exists.
    let found = unsafe { libc::kill(pid, 0) } == 0;
    found || io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

#[cfg(unix)]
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

#[cfg(unix)]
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

#[cfg(unix)]
const MUX_HELLO: u32 = 1;
#[cfg(unix)]
const MUX_VERSION: u32 = 4;
#[cfg(unix)]
const MUX_ALIVE_CHECK: u32 = 0x10000004;
#[cfg(unix)]
const MUX_ALIVE: u32 = 0x80000005;
#[cfg(unix)]
const MUX_TERMINATE: u32 = 0x10000005;
#[cfg(unix)]
const MUX_OK: u32 = 0x80000001;

#[cfg(unix)]
struct Mux(UnixStream);

#[cfg(unix)]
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
        match self.reply(8, MUX_OK, 1).await {
            // The master may exit before it sends its reply, as `ssh -O exit`
            // expects too.
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset
                ) =>
            {
                Ok(())
            }
            result => result,
        }
    }

    fn invalid() -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, "Unexpected OpenSSH mux reply")
    }
}

#[cfg(unix)]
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

#[cfg(all(unix, not(target_os = "linux")))]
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

#[cfg(unix)]
pub(crate) struct Master {
    pub(crate) spec: ConnectionSpec,
    pub(crate) control_dir: PathBuf,
    process: Process,
    control_path: Option<PathBuf>,
    /// Whether the master was started with [`kex::LOG_VERBOSE`].
    log_kex: bool,
    pub(crate) kex: Option<KexInfo>,
}

#[cfg(unix)]
const MASTER_ARGS: [&str; 6] = [
    "-M",
    "-N",
    "-o",
    "ControlMaster=yes",
    "-o",
    "ControlPersist=no",
];

#[cfg(unix)]
fn spawn_master(
    spec: &ConnectionSpec,
    directory: &Path,
    askpass: &askpass::Server,
    log_kex: bool,
) -> io::Result<Process> {
    let mut mode = MASTER_ARGS.to_vec();
    if log_kex {
        mode.extend(["-o", kex::LOG_VERBOSE]);
    }
    let mut cmd = command(spec, directory, &mode, &[]);
    askpass.configure(&mut cmd);
    Process::spawn(cmd.stdout(Stdio::null()))
}

#[cfg(unix)]
impl Master {
    pub(crate) fn pid(&self) -> Option<u32> {
        self.process.child.id()
    }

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
        // Probed once per process (`ssh -V`), so normally instant.
        let log_kex = tokio::select! {
            biased;
            _ = stopping.recv() => return Err(Error::Cancelled),
            _ = cancel.recv() => return Err(Error::Cancelled),
            supported = kex::log_verbose_supported() => supported,
        };
        let process = spawn_master(&spec, &control_dir, &askpass, log_kex)?;
        let mut master = Self {
            spec,
            control_dir,
            process,
            control_path,
            log_kex,
            kex: None,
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
            if master.log_kex {
                master.kex = master.process.kex().await;
            }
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
        let mut delay = Duration::from_millis(1);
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
                    1 => 2,
                    2 => 3,
                    3 => 5,
                    _ => 10,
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
                    self.process =
                        spawn_master(&self.spec, &self.control_dir, askpass, self.log_kex)?;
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

/// Win32-OpenSSH has no dependable `ControlMaster`, so there is no master
/// process. The SFTP channel's own `ssh.exe` is the connection, and the
/// askpass server stays alive for the session so that a terminal's `ssh.exe`
/// can ask its prompts, or reuse the cached password, the same way.
#[cfg(windows)]
pub(crate) struct Master {
    pub(crate) spec: ConnectionSpec,
    pub(crate) control_dir: PathBuf,
    pub(crate) askpass: askpass::Server,
    pub(crate) readiness_timeout: Duration,
    /// Filled in by `sftp::open`, whose `ssh.exe` is the connection.
    pub(crate) kex: Option<KexInfo>,
}

#[cfg(windows)]
impl Master {
    pub(crate) async fn connect(
        spec: ConnectionSpec,
        askpass: askpass::Server,
        readiness_timeout: Duration,
        _stopping: &async_channel::Receiver<()>,
        cancel: &async_channel::Receiver<()>,
    ) -> Result<Self, Error> {
        if cancel.is_closed() {
            return Err(Error::Cancelled);
        }
        Ok(Self {
            control_dir: askpass.directory().to_owned(),
            spec,
            askpass,
            readiness_timeout,
            kex: None,
        })
    }

    /// The SFTP channel owns the connection; closing it disconnects.
    pub(crate) async fn disconnect(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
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
            assert_eq!(request, [0, 0, 0, 8, 0x10, 0, 0, 5, 0, 0, 0, 1]);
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
    #[cfg(unix)]
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[cfg(unix)]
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
    fn an_alias_keeps_what_the_ssh_configuration_says() {
        let auth = Auth::SshConfig {
            user: "ana".into(),
            port: 2222,
        };
        let mut spec = ConnectionSpec::new("web-1".into(), 2222, "ana".into(), auth);
        let argv = |spec: &ConnectionSpec| {
            let args = spec.argv(Path::new("/tmp/vela-1"), &[], &[]);
            Vec::from_iter(args.into_iter().map(|arg| arg.into_string().unwrap()))
        };
        let args = argv(&spec);
        assert_eq!(args[args.len() - 2..], ["--", "web-1"]);
        for option in ["-p", "Identit", "Authentication"] {
            assert!(!args.iter().any(|arg| arg.contains(option)), "{args:?}");
        }
        // Edited in Vela since.
        spec.user = "root".into();
        spec.port = 22;
        let args = argv(&spec);
        assert_eq!(args[args.len() - 4..], ["-p", "22", "--", "root@web-1"]);
    }

    #[cfg(unix)]
    #[test]
    fn sockets_name_their_profile_and_process() {
        let mut spec = ConnectionSpec::new("host".into(), 22, "user".into(), Auth::Password);
        assert_eq!(spec.control_prefix(), None);
        spec.server_id = Some("a".into());
        let profile = spec.profile_prefix().unwrap();
        let prefix = spec.control_prefix().unwrap();
        // A longer prefix would not fit in a macOS socket path.
        assert_eq!(prefix.len(), 17);
        let hash = "0123456789abcdef0123456789abcdef01234567";
        let name = format!("{prefix}{hash}");
        let own = std::process::id() as libc::pid_t;
        assert_eq!(socket_owner(&name, &profile), Some(own));

        spec.server_id = Some("b".into());
        assert_eq!(socket_owner(&name, &spec.profile_prefix().unwrap()), None);
        for other in [
            // Earlier versions, without a PID.
            format!("{profile}00000001-{hash}"),
            // Not a PID that can be checked.
            format!("{profile}00000000_{hash}"),
            format!("{profile}ffffffff_{hash}"),
            // OpenSSH's temporary name while it creates the socket.
            format!("{profile}00000001_{hash}.AbCdEfGhIjKlMnOp"),
        ] {
            assert_eq!(socket_owner(&other, &profile), None, "{other}");
        }
    }

    #[cfg(unix)]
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

    #[cfg(unix)]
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
            assert_eq!(
                terminal_here_command(&path).unwrap_err().kind(),
                io::ErrorKind::InvalidInput,
            );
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

    #[cfg(unix)]
    #[test]
    fn a_terminal_here_command_starts_the_shell_in_that_folder() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join(r"-it\'s & ñ $HOME");
        fs::create_dir(&folder).unwrap();
        let shell = dir.path().join("shell");
        fs::write(&shell, "#!/bin/sh\npwd -P").unwrap();
        fs::set_permissions(&shell, fs::Permissions::from_mode(0o700)).unwrap();
        let directory = folder.to_str().unwrap();
        let command = terminal_here_command(directory).unwrap();
        assert!(command.ends_with(&shell_quote(directory)));
        let output = std::process::Command::new("sh")
            .env("SHELL", &shell)
            .args(["-c", &command])
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output.stderr);
        assert_eq!(
            String::from_utf8(output.stdout).unwrap().trim_end(),
            folder.canonicalize().unwrap().to_str().unwrap(),
        );
    }

    #[cfg(unix)]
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

    #[cfg(unix)]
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

    #[cfg(unix)]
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

    #[cfg(unix)]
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

    #[cfg(unix)]
    #[test]
    fn master_pid_is_parsed_from_check_output() {
        assert_eq!(master_pid(b"Master running (pid=1234)\n"), Some(1234));
        assert_eq!(
            master_pid(b"Control socket connect(/tmp/x): No such file\n"),
            None
        );
        assert_eq!(master_pid(b""), None);
    }

    #[cfg(unix)]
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

    #[cfg(unix)]
    #[test]
    fn control_path_maximum_counts_bytes() {
        assert!(check_control_path(Path::new(&format!("/a{}", "ñ".repeat(20)))).is_ok());
        assert!(check_control_path(Path::new(&format!("/a{}b", "ñ".repeat(20)))).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn key_file_argv_passes_the_private_key_next_to_the_public_one() {
        let dir = tempfile::tempdir().unwrap();
        let private = dir.path().join("id_ed25519");
        let public = dir.path().join("id_ed25519.pub");
        let agent_only = dir.path().join("agent_only.pub");
        for path in [&private, &public, &agent_only] {
            fs::write(path, "key").unwrap();
        }
        let identity_file = |identity_pub: &Path| {
            let spec = ConnectionSpec::new(
                "host".into(),
                22,
                "user".into(),
                Auth::Agent {
                    identity_pub: identity_pub.into(),
                    agent_socket: Some("none".into()),
                },
            );
            let argv = spec.argv(Path::new("/tmp/vela-1"), &[], &[]);
            let values: Vec<_> = argv
                .iter()
                .filter_map(|arg| arg.to_str()?.strip_prefix("IdentityFile="))
                .collect();
            assert_eq!(values.len(), 1, "{argv:?}");
            assert!(argv.iter().any(|arg| arg == "IdentitiesOnly=yes"));
            assert!(argv.iter().any(|arg| arg == "IdentityAgent=none"));
            (values[0].to_owned(), spec.auth.identity_file())
        };
        assert_eq!(
            identity_file(&public),
            (private.display().to_string(), Some(private.clone()))
        );
        // A private key path is passed as is, and without a sibling only an agent can sign.
        assert_eq!(
            identity_file(&private),
            (private.display().to_string(), Some(private.clone()))
        );
        assert_eq!(
            identity_file(&agent_only),
            (agent_only.display().to_string(), Some(agent_only.clone()))
        );
        assert_eq!(private_identity(&agent_only), None);
        assert_eq!(Auth::Password.identity_file(), None);
    }

    #[cfg(windows)]
    #[test]
    fn exec_command_is_noninteractive_and_disables_forwarding() {
        let mut spec = ConnectionSpec::new(
            "host".into(),
            22,
            "user".into(),
            Auth::Agent {
                identity_pub: "identity.pub".into(),
                agent_socket: None,
            },
        );
        for password in [false, true] {
            if password {
                spec.auth = Auth::Password;
            }
            let args = spec.exec_command(Path::new(r"C:\temp"), "pwd");
            for required in [
                "ForwardAgent=no",
                "ClearAllForwardings=yes",
                "StrictHostKeyChecking=yes",
                "-T",
            ] {
                assert!(args.iter().any(|arg| arg == required));
            }
            assert_eq!(args.iter().any(|arg| arg == "BatchMode=yes"), !password);
        }
    }

    #[cfg(unix)]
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

    #[cfg(windows)]
    #[test]
    fn windows_argv_has_no_control_master() {
        let spec = ConnectionSpec::new("host".into(), 22, "user".into(), Auth::Password);
        assert_eq!(
            spec.argv(Path::new("C:/unused"), &["-s"], &["sftp"]),
            [
                "-s",
                "-o",
                "PreferredAuthentications=password,keyboard-interactive",
                "-o",
                "PubkeyAuthentication=no",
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

    #[cfg(windows)]
    #[test]
    fn windows_paths_are_quoted_for_ssh_config_parsing() {
        let spec = ConnectionSpec {
            known_hosts: Some(r"C:\Users\Ana María\known_hosts".into()),
            ..ConnectionSpec::new(
                "host".into(),
                22,
                "user".into(),
                Auth::Agent {
                    identity_pub: r"C:\Users\Ana María\.ssh\id_ed25519.pub".into(),
                    agent_socket: Some(r"\\.\pipe\openssh-ssh-agent".into()),
                },
            )
        };
        let argv = spec.argv(Path::new("C:/unused"), &[], &[]);
        for expected in [
            r#"UserKnownHostsFile="C:\\Users\\Ana María\\known_hosts""#,
            r#"IdentityFile="C:\\Users\\Ana María\\.ssh\\id_ed25519.pub""#,
            r#"IdentityAgent="\\\\.\\pipe\\openssh-ssh-agent""#,
        ] {
            assert!(
                argv.iter().any(|arg| arg == expected),
                "{expected}: {argv:?}"
            );
        }
        assert!(
            !argv
                .iter()
                .any(|arg| arg.to_string_lossy().contains("Control"))
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_terminals_authenticate_through_askpass() {
        let password = ConnectionSpec::new("host".into(), 2200, "user".into(), Auth::Password);
        let argv = password.terminal_command(Path::new("C:/unused"), "exec sh");
        assert_eq!(argv[..2], ["-t", "-o"]);
        assert!(!argv.iter().any(|arg| arg == "BatchMode=yes"));
        assert_eq!(argv.last().unwrap(), "exec sh");

        let agent = ConnectionSpec::new(
            "host".into(),
            22,
            "user".into(),
            Auth::Agent {
                identity_pub: r"C:\missing\agent-only.pub".into(),
                agent_socket: None,
            },
        );
        let argv = agent.terminal_command(Path::new("C:/unused"), "exec sh");
        assert_eq!(argv[..3], ["-o", "BatchMode=yes", "-t"]);
    }

    #[cfg(windows)]
    #[test]
    fn windows_ssh_is_the_system_client_and_needs_no_unix_folders() {
        let spec = ConnectionSpec::new("host".into(), 22, "user".into(), Auth::Password);
        let ssh = command(&spec, Path::new("C:/unused"), &["-G"], &[]);
        assert_eq!(Path::new(ssh.as_std().get_program()), ssh_program());
        assert!(ssh_program().ends_with("ssh.exe"));
        assert!(control_dir().unwrap().ends_with("vela"));
    }
}
