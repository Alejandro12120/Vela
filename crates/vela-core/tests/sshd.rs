//! Integration tests against a loopback OpenSSH server. They need `/usr/sbin/sshd`,
//! Unix sockets and `ControlMaster`, so they only run on Unix.
#![cfg(all(unix, feature = "desktop"))]

use std::{
    fs::{self, File},
    future::Future,
    io,
    net::{TcpListener, TcpStream},
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};

use tempfile::TempDir;
use tokio::time::timeout;
use vela_core::{
    Auth, Client, ConnectCancel, ConnectionSpec, EntryKind, Error, ExecOptions, Session, askpass,
    permissions,
};

const SHORT_WAIT: Duration = Duration::from_secs(8);
const CONNECT_WAIT: Duration = Duration::from_secs(40);
const PASSPHRASE: &str = "throwaway Vela test passphrase";

struct Process(Child);

impl Process {
    fn spawn(command: &mut Command) -> Self {
        let child = command.stdin(Stdio::null()).spawn().unwrap();
        Self(child)
    }

    fn ready(&mut self, condition: impl FnMut() -> bool) {
        eventually(condition);
        assert_eq!(self.0.try_wait().unwrap(), None);
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn eventually(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + SHORT_WAIT;
    while !condition() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for test process"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

fn run(command: &mut Command) -> std::process::Output {
    // Files let a timed-out child be killed without pipe backpressure.
    use std::io::{Read, Seek};
    let mut stdout = tempfile::tempfile().unwrap();
    let mut stderr = tempfile::tempfile().unwrap();
    let mut process = Process::spawn(
        command
            .stdout(stdout.try_clone().unwrap())
            .stderr(stderr.try_clone().unwrap()),
    );
    let mut status = None;
    eventually(|| {
        status = process.0.try_wait().unwrap();
        status.is_some()
    });
    let mut output = std::process::Output {
        status: status.unwrap(),
        stdout: Vec::new(),
        stderr: Vec::new(),
    };
    stdout.rewind().unwrap();
    stderr.rewind().unwrap();
    stdout.read_to_end(&mut output.stdout).unwrap();
    stderr.read_to_end(&mut output.stderr).unwrap();
    output
}

fn checked(command: &mut Command) -> Vec<u8> {
    let output = run(command);
    assert!(
        output.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn generate(key: &Path, passphrase: &str) {
    checked(
        Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", passphrase, "-f"])
            .arg(key),
    );
}

struct Fixture {
    server: Option<Process>,
    _agent: Process,
    temp: TempDir,
    port: u16,
    user: String,
    /// Extra sshd_config lines for the next `start_server`.
    sshd_extra: String,
}

impl Fixture {
    fn start() -> Self {
        let temp = tempfile::Builder::new()
            .prefix("vela-sshd-")
            .tempdir_in("/tmp")
            .unwrap();
        let base = temp.path();
        for (name, passphrase) in [("host", ""), ("a", ""), ("b", ""), ("c", PASSPHRASE)] {
            generate(&base.join(name), passphrase);
        }
        File::create(base.join("config")).unwrap();
        File::create(base.join("known_hosts")).unwrap();
        fs::copy(base.join("b.pub"), base.join("authorized")).unwrap();

        let socket = base.join("agent");
        let mut agent = Process::spawn(
            Command::new("ssh-agent")
                .args(["-D", "-a"])
                .arg(&socket)
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        );
        agent.ready(|| socket.exists());
        checked(
            Command::new("ssh-add")
                .env("SSH_AUTH_SOCK", &socket)
                .env_remove("SSH_AGENT_PID")
                .arg(base.join("a"))
                .arg(base.join("b")),
        );

        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);

        let user = String::from_utf8(checked(Command::new("id").arg("-un")))
            .unwrap()
            .trim()
            .to_owned();
        assert_ne!(user, "root", "run the fixture as a regular user");
        let mut fixture = Self {
            server: None,
            _agent: agent,
            temp,
            port,
            user,
            sshd_extra: String::new(),
        };
        fixture.start_server();
        fixture
    }

    fn path(&self, name: &str) -> PathBuf {
        self.temp.path().join(name)
    }

    fn start_server(&mut self) {
        let cfg = self.path("sshd_config");
        let base = self.temp.path().display();
        fs::write(
            &cfg,
            format!(
                "ListenAddress 127.0.0.1\nPort {}\nHostKey {base}/host\nPidFile {base}/pid\n\
             AuthorizedKeysFile {base}/authorized\nUsePAM no\nStrictModes no\n\
             PasswordAuthentication no\nKbdInteractiveAuthentication no\nMaxAuthTries 1\n\
             Subsystem sftp internal-sftp\n{}",
                self.port, self.sshd_extra,
            ),
        )
        .unwrap();
        let log = self.path("sshd.log");
        let mut server = Process::spawn(
            Command::new("/usr/sbin/sshd")
                .args(["-D", "-e", "-f"])
                .arg(cfg)
                .stdout(Stdio::null())
                .stderr(File::create(&log).unwrap()),
        );
        let address = ([127, 0, 0, 1], self.port).into();
        let deadline = Instant::now() + SHORT_WAIT;
        loop {
            assert!(
                Instant::now() < deadline && server.0.try_wait().unwrap().is_none(),
                "sshd did not start: {}",
                fs::read_to_string(&log).unwrap(),
            );
            if TcpStream::connect_timeout(&address, Duration::from_millis(100)).is_ok() {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        self.server = Some(server);
    }

    fn replace_host_key(&mut self) {
        drop(self.server.take());
        fs::remove_file(self.path("host")).unwrap();
        fs::remove_file(self.path("host.pub")).unwrap();
        generate(&self.path("host"), "");
        self.start_server();
    }

    fn spec(&self, identity: &str) -> ConnectionSpec {
        let mut spec = ConnectionSpec::new(
            "127.0.0.1".into(),
            self.port,
            self.user.clone(),
            Auth::Agent {
                identity_pub: self.path(identity),
                agent_socket: Some(self.path("agent")),
            },
        );
        spec.ssh_config = Some(self.path("config"));
        spec.known_hosts = Some(self.path("known_hosts"));
        spec
    }

    fn control_check(&self) -> std::process::Output {
        // SAFETY: geteuid has no preconditions.
        let uid = unsafe { libc::geteuid() };
        run(Command::new("/usr/bin/ssh")
            .env_remove("SSH_AUTH_SOCK")
            .arg("-F")
            .arg(self.path("config"))
            .arg("-o")
            .arg(format!(
                "UserKnownHostsFile={}",
                self.path("known_hosts").display()
            ))
            .arg("-o")
            .arg(format!("ControlPath=/tmp/vela-{uid}/%C"))
            .args([
                "-O",
                "check",
                "-p",
                &self.port.to_string(),
                "--",
                &format!("{}@127.0.0.1", self.user),
            ]))
    }
}

fn client() -> Client {
    Client::new(env!("CARGO_BIN_EXE_vela-askpass").into()).unwrap()
}

async fn connect(
    client: &Client,
    spec: ConnectionSpec,
    mut handle: impl FnMut(askpass::Request),
) -> Result<Session, Error> {
    timeout(CONNECT_WAIT, async {
        let connection = client.connect(spec);
        tokio::pin!(connection);
        loop {
            tokio::select! {
                result = &mut connection => break result,
                request = client.next_prompt() => handle(request.expect("askpass channel closed")),
            }
        }
    })
    .await
    .expect("connection timed out")
}

fn unexpected(request: askpass::Request) {
    panic!("unexpected askpass prompt: {:?}", request.kind);
}

async fn trust_first(client: &Client, spec: ConnectionSpec) -> Session {
    let mut prompts = 0;
    let session = connect(client, spec, |request| {
        let askpass::Kind::HostKeyConfirm { fingerprint } = &request.kind else {
            unexpected(request);
            return;
        };
        assert!(fingerprint.starts_with("SHA256:"));
        assert!(
            request
                .prompt
                .contains("Are you sure you want to continue connecting")
        );
        eprintln!(
            "Host-key prompt (hint {:?}): {}",
            request.hint, request.prompt
        );
        prompts += 1;
        request.respond(Some("yes".into()));
    })
    .await
    .unwrap();
    assert_eq!(prompts, 1);
    session
}

#[tokio::test]
async fn session_from_external_sftp_stream_lists_directory() {
    let fixture = Fixture::start();
    let directory = fixture.path("external-stream");
    fs::create_dir(&directory).unwrap();
    fs::create_dir(directory.join("folder")).unwrap();
    fs::write(directory.join("file ñ.txt"), b"stream contents").unwrap();

    // The caller establishes the subsystem itself, without Client or a master.
    let mut child = tokio::process::Command::new("/usr/bin/ssh")
        .arg("-F")
        .arg(fixture.path("config"))
        .arg("-o")
        .arg(format!(
            "UserKnownHostsFile={}",
            fixture.path("known_hosts").display()
        ))
        .args([
            "-o",
            "StrictHostKeyChecking=accept-new",
            "-o",
            "BatchMode=yes",
            "-o",
            "IdentitiesOnly=yes",
        ])
        .arg("-i")
        .arg(fixture.path("b"))
        .arg("-p")
        .arg(fixture.port.to_string())
        .arg("-s")
        .arg(format!("{}@127.0.0.1", fixture.user))
        .arg("sftp")
        .env_remove("SSH_AUTH_SOCK")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let reader = child.stdout.take().unwrap();
    let writer = child.stdin.take().unwrap();
    let session = within(Session::from_stream(reader, writer, None)).await;
    assert!(session.kex().is_none());
    assert!(session.process_ids().is_empty());
    let entries = within(session.list_dir(directory.clone())).await;
    assert_eq!(entries.len(), 2);
    let find = |name: &str| entries.iter().find(|entry| entry.name == name).unwrap();
    assert_eq!(find("folder").kind, EntryKind::Directory);
    assert_eq!(find("file ñ.txt").kind, EntryKind::File);
    assert_eq!(find("file ñ.txt").size, Some(15));
    let file = within(session.stat(directory.join("file ñ.txt"))).await;
    assert_eq!(file.size, Some(15));
    assert!(!session.is_closed());
    disconnect(&session).await;
    timeout(SHORT_WAIT, session.closed()).await.unwrap();
    assert!(session.is_closed());
    assert!(
        timeout(SHORT_WAIT, child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
}

#[tokio::test]
async fn login_removes_askpass_socket_and_launcher_before_sftp_is_ready() {
    let fixture = Fixture::start();
    let record = fixture.path("askpass.paths");
    let wrapper = fixture.path("askpass-wrapper");
    let quote = vela_core::shell_quote;
    fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$VELA_ASKPASS_SOCK\" \"$SSH_ASKPASS\" > {}\nexec {} \"$@\"\n",
            quote(record.to_str().unwrap()),
            quote(env!("CARGO_BIN_EXE_vela-askpass")),
        ),
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    let client = Client::new(wrapper).unwrap();
    let mut askpass_paths = Vec::new();
    let session = connect(&client, fixture.spec("b.pub"), |request| {
        assert!(matches!(request.kind, askpass::Kind::HostKeyConfirm { .. }));
        askpass_paths = fs::read_to_string(&record)
            .unwrap()
            .lines()
            .map(PathBuf::from)
            .collect();
        assert_eq!(askpass_paths.len(), 2);
        assert!(askpass_paths.iter().all(|path| path.exists()));
        request.respond(Some("yes".into()));
    })
    .await
    .unwrap();
    assert_eq!(askpass_paths.len(), 2);
    assert!(askpass_paths.iter().all(|path| !path.exists()));
    disconnect(&session).await;
}

async fn disconnect(session: &Session) {
    timeout(SHORT_WAIT, session.disconnect())
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn an_alias_connects_with_what_the_ssh_configuration_says() {
    let fixture = Fixture::start();
    let config = fixture.path("config");
    fs::write(
        &config,
        format!(
            "Host web\n  HostName 127.0.0.1\n  Port {}\n  User {}\n  IdentityFile {}\n\
             \x20 IdentitiesOnly yes\n  RemoteCommand false\n  RequestTTY force\n",
            fixture.port,
            fixture.user,
            fixture.path("b").display(),
        ),
    )
    .unwrap();
    let hosts = vela_core::ssh_config::hosts(&config, fixture.temp.path());
    let mut spec = hosts[0].server().connection_spec();
    spec.ssh_config = Some(config);
    spec.known_hosts = Some(fixture.path("known_hosts"));
    let session = trust_first(&client(), spec).await;
    assert!(session.list_dir(fixture.temp.path().into()).await.is_ok());
    disconnect(&session).await;
}

#[tokio::test]
async fn selects_one_agent_identity() {
    let fixture = Fixture::start();
    let client = client();
    let spec = fixture.spec("b.pub");
    let identities = timeout(SHORT_WAIT, client.effective_identities(spec.clone()))
        .await
        .unwrap()
        .unwrap();
    // The private key beside the chosen `.pub` is what ssh loads.
    assert_eq!(identities, vec![fixture.path("b")]);
    let session = trust_first(&client, spec).await;
    disconnect(&session).await;
    assert!(matches!(
        connect(&client, fixture.spec("a.pub"), unexpected).await,
        Err(Error::AuthFailed { .. })
    ));
}

fn fingerprints(output: Vec<u8>) -> Vec<String> {
    // Both `ssh-add -l` and `ssh-keygen -l` print `bits SHA256:… comment (type)`.
    String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|line| line.split_whitespace().nth(1).unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn lists_agent_keys_and_connects_with_the_stored_public_key() {
    let fixture = Fixture::start();
    let keys = timeout(
        SHORT_WAIT,
        vela_core::agent::list_identities(&fixture.path("agent")),
    )
    .await
    .unwrap()
    .unwrap();
    let expected = fingerprints(checked(
        Command::new("ssh-add")
            .env("SSH_AUTH_SOCK", fixture.path("agent"))
            .env_remove("SSH_AGENT_PID")
            .args(["-l", "-E", "sha256"]),
    ));
    assert_eq!(expected.len(), 2);
    assert_eq!(
        keys.iter().map(|key| key.fingerprint()).collect::<Vec<_>>(),
        expected
    );
    assert!(keys.iter().all(|key| key.key_type == "ssh-ed25519"));

    // Store the key the server accepts and compare it with ssh-keygen.
    let wanted = fingerprints(checked(
        Command::new("ssh-keygen")
            .args(["-l", "-E", "sha256", "-f"])
            .arg(fixture.path("b.pub")),
    ));
    let key = keys
        .iter()
        .find(|key| key.fingerprint() == wanted[0])
        .unwrap();
    let config = tempfile::tempdir().unwrap();
    let stored = vela_core::agent::store_public_key(config.path(), key).unwrap();
    assert_eq!(
        fingerprints(checked(
            Command::new("ssh-keygen")
                .args(["-l", "-E", "sha256", "-f"])
                .arg(&stored)
        )),
        wanted
    );
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&stored), 0o600);
    assert_eq!(mode(&config.path().join("keys")), 0o700);
    assert_eq!(
        vela_core::agent::read_public_key(&stored)
            .unwrap()
            .fingerprint(),
        wanted[0]
    );

    let client = client();
    let spec = fixture.spec(stored.to_str().unwrap());
    let identities = timeout(SHORT_WAIT, client.effective_identities(spec.clone()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(identities, vec![stored.clone()]);
    let session = trust_first(&client, spec).await;
    disconnect(&session).await;
}

/// The connection-owning ssh reports the algorithms it negotiated with the
/// target. Local OpenSSH (10.x here) offers a hybrid post-quantum exchange by
/// default; a client limited to curve25519 must be reported as classical.
#[tokio::test]
async fn reports_the_negotiated_key_exchange() {
    let mut fixture = Fixture::start();
    let client = client();
    let session = trust_first(&client, fixture.spec("b.pub")).await;
    let kex = session.kex().expect("key exchange reported").clone();
    eprintln!("Default key exchange: {kex:?}");
    assert!(kex.is_post_quantum(), "{kex:?}");
    assert_eq!(kex.host_key.as_deref(), Some("ssh-ed25519"));
    assert!(kex.outgoing.is_some() && kex.incoming.is_some());
    disconnect(&session).await;

    fs::write(fixture.path("config"), "KexAlgorithms curve25519-sha256\n").unwrap();
    let session = connect(&client, fixture.spec("b.pub"), unexpected)
        .await
        .unwrap();
    let kex = session.kex().expect("key exchange reported");
    eprintln!("Restricted key exchange: {kex:?}");
    assert_eq!(kex.algorithm, "curve25519-sha256");
    assert!(!kex.is_post_quantum());
    disconnect(&session).await;

    // A server without a post-quantum exchange, as an older OpenSSH would be.
    fs::write(fixture.path("config"), "").unwrap();
    drop(fixture.server.take());
    fixture.sshd_extra = "KexAlgorithms curve25519-sha256\n".into();
    fixture.start_server();
    let session = connect(&client, fixture.spec("b.pub"), unexpected)
        .await
        .unwrap();
    let kex = session.kex().expect("key exchange reported");
    eprintln!("Server-limited key exchange: {kex:?}");
    assert_eq!(kex.algorithm, "curve25519-sha256");
    assert!(!kex.is_post_quantum());
    disconnect(&session).await;

    // Error text keeps only what OpenSSH prints without debug logging. The
    // OpenSSH 10.1+ post-quantum warning is not part of it either.
    let Err(Error::AuthFailed { stderr, .. }) =
        connect(&client, fixture.spec("a.pub"), unexpected).await
    else {
        panic!("expected an authentication failure");
    };
    // With `MaxAuthTries 1` the server's disconnect can reach the client
    // before its own "Permission denied" line, depending on timing and the
    // OpenSSH build, so either message is a valid failure report.
    assert!(
        stderr.contains("Permission denied") || stderr.contains("Too many authentication failures"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("debug") && !stderr.contains("kex:") && !stderr.contains("** "),
        "{stderr}"
    );
}

/// A ProxyJump client shares the master's stderr. Its own key exchange, even
/// when it logs at DEBUG, must not be reported as the target's.
#[tokio::test]
async fn reports_the_target_key_exchange_through_proxy_jump() {
    let fixture = Fixture::start();
    let client = client();
    disconnect(&trust_first(&client, fixture.spec("b.pub")).await).await;
    fs::write(
        fixture.path("config"),
        format!(
            "Host jump\n  HostName 127.0.0.1\n  Port {port}\n  User {user}\n  \
             KexAlgorithms curve25519-sha256\n  LogLevel DEBUG\n  IdentitiesOnly yes\n  \
             IdentityFile {identity}\n  IdentityAgent {agent}\n  UserKnownHostsFile {known}\n\
             Host 127.0.0.1\n  ProxyJump jump\n",
            port = fixture.port,
            user = fixture.user,
            identity = fixture.path("b.pub").display(),
            agent = fixture.path("agent").display(),
            known = fixture.path("known_hosts").display(),
        ),
    )
    .unwrap();
    let session = connect(&client, fixture.spec("b.pub"), unexpected)
        .await
        .unwrap();
    let kex = session.kex().expect("key exchange reported");
    eprintln!("Key exchange through ProxyJump: {kex:?}");
    assert!(kex.is_post_quantum(), "{kex:?}");
    disconnect(&session).await;
}

#[tokio::test]
async fn accepts_new_host_and_remembers_it() {
    let fixture = Fixture::start();
    let client = client();
    let spec = fixture.spec("b.pub");
    disconnect(&trust_first(&client, spec.clone()).await).await;
    disconnect(&connect(&client, spec, unexpected).await.unwrap()).await;
}

#[tokio::test]
async fn declines_new_host() {
    let fixture = Fixture::start();
    let client = client();
    let mut prompted = false;
    let result = connect(&client, fixture.spec("b.pub"), |request| {
        assert!(matches!(request.kind, askpass::Kind::HostKeyConfirm { .. }));
        prompted = true;
        request.respond(Some("no".into()));
    })
    .await;
    assert!(prompted);
    assert!(
        matches!(result, Err(Error::HostKeyRejected { .. })),
        "{:?}",
        result.err()
    );
}

#[tokio::test]
async fn rejects_changed_host_without_asking() {
    let mut fixture = Fixture::start();
    let client = client();
    let spec = fixture.spec("b.pub");
    disconnect(&trust_first(&client, spec.clone()).await).await;
    fixture.replace_host_key();
    let result = connect(&client, spec, unexpected).await;
    assert!(
        matches!(result, Err(Error::HostKeyChanged { .. })),
        "{:?}",
        result.err()
    );
}

#[tokio::test]
async fn prompts_for_private_key_passphrase() {
    let fixture = Fixture::start();
    let client = client();
    disconnect(&trust_first(&client, fixture.spec("b.pub")).await).await;
    fs::copy(fixture.path("c.pub"), fixture.path("authorized")).unwrap();
    let mut spec = fixture.spec("c");
    spec.auth = Auth::Agent {
        identity_pub: fixture.path("c"),
        agent_socket: Some("none".into()),
    };
    for (reply, succeeds) in [(PASSPHRASE, true), ("wrong", false)] {
        let mut prompts = 0;
        let result = connect(&client, spec.clone(), |request| {
            assert_eq!(request.kind, askpass::Kind::Passphrase);
            eprintln!(
                "Passphrase prompt (hint {:?}): {}",
                request.hint, request.prompt
            );
            prompts += 1;
            request.respond(Some(reply.into()));
        })
        .await;
        assert!(prompts > 0);
        if succeeds {
            disconnect(&result.unwrap()).await;
        } else {
            assert!(
                matches!(result, Err(Error::AuthFailed { .. })),
                "{:?}",
                result.err()
            );
        }
    }
}

/// "Use a Key File…" stores the public key. Without an agent, ssh must still
/// find the private key beside it and ask for its passphrase.
#[tokio::test]
async fn key_file_public_path_signs_with_the_private_key_without_an_agent() {
    let fixture = Fixture::start();
    let client = client();
    disconnect(&trust_first(&client, fixture.spec("b.pub")).await).await;
    for (key, passphrase) in [("c", Some(PASSPHRASE)), ("a", None)] {
        fs::copy(
            fixture.path(&format!("{key}.pub")),
            fixture.path("authorized"),
        )
        .unwrap();
        let mut spec = fixture.spec(&format!("{key}.pub"));
        let Auth::Agent { agent_socket, .. } = &mut spec.auth else {
            unreachable!()
        };
        *agent_socket = Some("none".into());
        let mut prompts = 0;
        let session = connect(&client, spec, |request| {
            assert_eq!(request.kind, askpass::Kind::Passphrase);
            prompts += 1;
            request.respond(passphrase.map(Into::into));
        })
        .await
        .unwrap();
        assert_eq!(prompts > 0, passphrase.is_some(), "key {key}");
        disconnect(&session).await;
    }
}

fn sha256(path: &Path) -> Vec<u8> {
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = Command::new("shasum");
        command.args(["-a", "256"]);
        command
    };
    #[cfg(not(target_os = "macos"))]
    let mut command = Command::new("sha256sum");
    checked(command.arg(path))
        .split(|byte| byte.is_ascii_whitespace())
        .next()
        .unwrap()
        .to_vec()
}

fn random_file(path: &Path) {
    let mut bytes = vec![0; 5 * 1024 * 1024];
    getrandom::fill(&mut bytes).unwrap();
    fs::write(path, bytes).unwrap();
}

async fn within<T>(future: impl Future<Output = Result<T, Error>>) -> T {
    timeout(SHORT_WAIT, future).await.unwrap().unwrap()
}

#[tokio::test]
async fn creates_empty_files_exclusively() {
    let fixture = Fixture::start();
    let client = client();
    let session = trust_first(&client, fixture.spec("b.pub")).await;
    let path = fixture.path("untitled.txt");
    within(session.create_file(path.clone())).await;
    assert_eq!(fs::read(&path).unwrap(), b"");

    fs::write(&path, b"keep this").unwrap();
    let link = fixture.path("dangling");
    symlink("missing", &link).unwrap();
    for occupied in [&path, &link] {
        let result = timeout(SHORT_WAIT, session.create_file(occupied.clone()))
            .await
            .unwrap();
        assert!(
            matches!(result, Err(Error::Io(error)) if error.kind() == io::ErrorKind::AlreadyExists)
        );
    }
    assert_eq!(fs::read(&path).unwrap(), b"keep this");
    assert_eq!(fs::read_link(link).unwrap(), Path::new("missing"));
    assert!(!fixture.path("missing").exists());
    disconnect(&session).await;
}

#[tokio::test]
async fn transfers_and_edits_files_in_place() {
    let fixture = Fixture::start();
    let client = client();
    let session = trust_first(&client, fixture.spec("b.pub")).await;
    let local = fixture.path("local");
    let downloaded = fixture.path("downloaded");
    let folder = fixture.path("remote");
    let cancel = Arc::new(AtomicBool::new(false));
    random_file(&local);
    within(session.mkdir(folder.clone())).await;

    for name in ["round trip.bin", "Prueba Vela #1 ñ.txt"] {
        let remote = folder.join(name);
        fs::write(&remote, b"old data").unwrap();
        fs::set_permissions(&remote, fs::Permissions::from_mode(0o640)).unwrap();
        let before = fs::metadata(&remote).unwrap();
        let progress = Arc::new(AtomicU64::new(0));
        let uploaded = progress.clone();
        within(session.upload(
            local.clone(),
            remote.clone(),
            move |count| {
                uploaded.store(count, Relaxed);
            },
            cancel.clone(),
        ))
        .await;
        assert_eq!(progress.load(Relaxed), 5 * 1024 * 1024);
        let after = fs::metadata(&remote).unwrap();
        assert_eq!(
            (before.ino(), before.mode(), before.uid()),
            (after.ino(), after.mode(), after.uid())
        );
        within(session.download(remote.clone(), downloaded.clone(), |_| {}, cancel.clone())).await;
        assert_eq!(sha256(&local), sha256(&downloaded));
        let entries = within(session.list_dir(folder.clone())).await;
        let entry = entries.iter().find(|entry| entry.name == name).unwrap();
        assert_eq!(
            (entry.kind, entry.size, entry.mode),
            (EntryKind::File, Some(after.len()), Some(0o640))
        );
        assert!(entry.mtime.is_some());

        let renamed = folder.join("renamed #ñ");
        within(session.rename(remote.clone(), renamed.clone())).await;
        assert!(!remote.exists());
        let link = folder.join("link");
        symlink(&renamed, &link).unwrap();
        let entry = within(session.stat(link.clone())).await;
        assert_eq!(entry.kind, EntryKind::Symlink);
        assert_eq!(entry.symlink_target_kind, Some(EntryKind::File));
        within(session.remove_file(link)).await;
        within(session.remove_file(renamed)).await;
    }
    assert!(within(session.list_dir(folder)).await.is_empty());
    disconnect(&session).await;
    let log = fs::read_to_string(fixture.path("sshd.log")).unwrap();
    assert_eq!(log.matches("Accepted publickey").count(), 1);
}

#[tokio::test]
async fn lists_directory_and_broken_symlink_targets() {
    let fixture = Fixture::start();
    let client = client();
    let session = trust_first(&client, fixture.spec("b.pub")).await;
    let folder = fixture.path("remote");
    fs::create_dir(&folder).unwrap();
    fs::create_dir(folder.join("destino # ñ")).unwrap();
    symlink("destino # ñ", folder.join("enlace")).unwrap();
    symlink("no existe", folder.join("roto")).unwrap();

    let entries = within(session.list_dir(folder)).await;
    let link = entries.iter().find(|entry| entry.name == "enlace").unwrap();
    assert_eq!(link.kind, EntryKind::Symlink);
    assert_eq!(link.symlink_target_kind, Some(EntryKind::Directory));
    let broken = entries.iter().find(|entry| entry.name == "roto").unwrap();
    assert_eq!(broken.kind, EntryKind::Symlink);
    assert_eq!(broken.symlink_target_kind, None);
    disconnect(&session).await;
}

#[tokio::test]
async fn cancelled_download_removes_partial_and_keeps_session_usable() {
    let fixture = Fixture::start();
    let client = client();
    let session = trust_first(&client, fixture.spec("b.pub")).await;
    let source = fixture.path("source");
    let partial = fixture.path("partial");
    random_file(&source);
    let cancel = Arc::new(AtomicBool::new(false));
    let signal = cancel.clone();
    let download = session.download(
        source.clone(),
        partial.clone(),
        move |count| {
            if count >= 1024 * 1024 {
                signal.store(true, Relaxed);
            }
        },
        cancel,
    );
    assert!(matches!(
        timeout(SHORT_WAIT, download).await.unwrap(),
        Err(Error::Cancelled)
    ));
    assert_eq!(
        fs::metadata(partial).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert_eq!(
        within(session.stat(source)).await.size,
        Some(5 * 1024 * 1024)
    );
    disconnect(&session).await;
}

fn ssh_children(fixture: &Fixture) -> Vec<u32> {
    let procs = checked(Command::new("ps").args(["-axo", "pid=,command="]));
    let config = format!(" -F {} ", fixture.path("config").display());
    String::from_utf8_lossy(&procs)
        .lines()
        .filter_map(|line| {
            let (pid, command) = line.trim().split_once(' ')?;
            (command.trim_start().starts_with("/usr/bin/ssh ") && command.contains(&config))
                .then(|| pid.parse().unwrap())
        })
        .collect()
}

fn ssh_using(marker: &str) -> Vec<u32> {
    let procs = checked(Command::new("ps").args(["-axo", "pid=,command="]));
    String::from_utf8_lossy(&procs)
        .lines()
        .filter_map(|line| {
            let (pid, command) = line.trim().split_once(' ')?;
            (command.trim_start().starts_with("/usr/bin/ssh ") && command.contains(marker))
                .then(|| pid.parse().unwrap())
        })
        .collect()
}

#[tokio::test]
async fn session_process_ids_are_its_sampled_ssh_children() {
    let fixture = Fixture::start();
    let client = client();
    let session = trust_first(&client, fixture.spec("b.pub")).await;
    let mut expected = ssh_children(&fixture);
    expected.sort_unstable();
    let mut ids = session.process_ids().to_vec();
    ids.sort_unstable();
    assert_eq!(ids, expected, "master and SFTP ssh processes");
    let snapshot = vela_core::usage::Sampler::new().sample().unwrap();
    for pid in &ids {
        let process = snapshot
            .ssh
            .iter()
            .find(|process| process.pid == *pid)
            .expect("sampled ssh child");
        assert!(process.usage.memory > 0);
    }
    disconnect(&session).await;
}

#[tokio::test]
async fn disconnect_and_drop_reap_ssh_processes_and_unlink_socket() {
    use std::os::unix::fs::FileTypeExt;
    let fixture = Fixture::start();
    let client = client();

    for explicit in [true, false] {
        let session = if explicit {
            trust_first(&client, fixture.spec("b.pub")).await
        } else {
            connect(&client, fixture.spec("b.pub"), unexpected)
                .await
                .unwrap()
        };
        assert!(fixture.control_check().status.success());
        let children = ssh_children(&fixture);
        assert_eq!(children.len(), 2, "master and SFTP ssh processes");
        // Identify the master socket with a control check against each socket.
        // SAFETY: geteuid has no preconditions.
        let uid = unsafe { libc::geteuid() };
        let socket = fs::read_dir(format!("/tmp/vela-{uid}"))
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_type().unwrap().is_socket() && entry.file_name().len() == 40)
            .find(|entry| {
                let result = run(Command::new("/usr/bin/ssh")
                    .arg("-F")
                    .arg(fixture.path("config"))
                    .arg("-S")
                    .arg(entry.path())
                    .args(["-O", "check", "--", "127.0.0.1"]));
                let stderr = String::from_utf8_lossy(&result.stderr);
                result.status.success()
                    && children
                        .iter()
                        .any(|pid| stderr.contains(&format!("(pid={pid})")))
            })
            .expect("master's control socket")
            .path();
        if explicit {
            disconnect(&session).await;
        }
        drop(session);
        eventually(|| !socket.exists() && ssh_children(&fixture).is_empty());
        assert!(!fixture.control_check().status.success());
    }
}

#[tokio::test]
async fn another_instance_keeps_its_connection_until_it_dies() {
    let fixture = Fixture::start();
    let host_key = fs::read_to_string(fixture.path("host.pub")).unwrap();
    fs::write(
        fixture.path("known_hosts"),
        format!("[127.0.0.1]:{} {host_key}", fixture.port),
    )
    .unwrap();
    // Short, since the socket path has to fit in 103 bytes on macOS.
    let control = tempfile::Builder::new()
        .prefix("vela-c-")
        .tempdir_in("/tmp")
        .unwrap();
    fs::set_permissions(control.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let client = client();
    let mut spec = fixture.spec("b.pub");
    spec.server_id = Some("server".into());
    let open = || async {
        // Dropping the handle cancels the connection.
        let cancel = ConnectCancel::new();
        timeout(
            CONNECT_WAIT,
            client.connect_in_control_dir(spec.clone(), control.path().to_owned(), cancel.clone()),
        )
        .await
        .expect("connection timed out")
        .unwrap()
    };
    // The profile, the PID and OpenSSH's hash of the destination.
    let sockets = || -> Vec<String> {
        fs::read_dir(control.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.len() == 8 + 8 + 1 + 40)
            .collect()
    };

    let session = open().await;
    let own = sockets();
    assert_eq!(own.len(), 1);
    let own = &own[0];
    assert_eq!(own[8..16], format!("{:08x}", std::process::id()));
    disconnect(&session).await;
    drop(session);
    eventually(|| sockets().is_empty());

    // A second Vela, connected to the same server with the same profile.
    let instance = Process::spawn(Command::new("sleep").arg("600"));
    let name = format!("{}{:08x}{}", &own[..8], instance.0.id(), &own[16..]);
    let theirs = control.path().join(name);
    let mut master = Process::spawn(
        Command::new("/usr/bin/ssh")
            .args(["-M", "-N", "-F"])
            .arg(fixture.path("config"))
            .arg("-S")
            .arg(&theirs)
            .args(["-o", "IdentitiesOnly=yes", "-o", "BatchMode=yes"])
            .args(
                [
                    ("UserKnownHostsFile", "known_hosts"),
                    ("IdentityFile", "b.pub"),
                    ("IdentityAgent", "agent"),
                ]
                .iter()
                .flat_map(|(option, name)| {
                    [
                        "-o".to_owned(),
                        format!("{option}={}", fixture.path(name).display()),
                    ]
                }),
            )
            .args(["-p", &fixture.port.to_string(), "--"])
            .arg(format!("{}@127.0.0.1", fixture.user)),
    );
    master.ready(|| theirs.exists());

    let session = open().await;
    assert_eq!(sockets().len(), 2);
    disconnect(&session).await;
    drop(session);
    eventually(|| sockets().len() == 1);
    assert!(theirs.exists());
    assert_eq!(master.0.try_wait().unwrap(), None);

    // Once that Vela is gone, connecting ends the master it left behind.
    drop(instance);
    let session = open().await;
    eventually(|| master.0.try_wait().unwrap().is_some());
    assert!(!theirs.exists());
    assert_eq!(sockets().len(), 1);
    disconnect(&session).await;
}

#[tokio::test]
#[ignore = "requires a password-enabled sshd in the Linux test container"]
async fn password_authentication() {
    let host = std::env::var("VELA_TEST_PW_HOST").unwrap();
    let port = std::env::var("VELA_TEST_PW_PORT").unwrap().parse().unwrap();
    let user = std::env::var("VELA_TEST_PW_USER").unwrap();
    let password = std::env::var("VELA_TEST_PW_PASSWORD").unwrap();
    let temp = tempfile::Builder::new()
        .prefix("vela-pw-")
        .tempdir_in("/tmp")
        .unwrap();
    let mut spec = ConnectionSpec::new(host, port, user, Auth::Password);
    for name in ["config", "known_hosts"] {
        File::create(temp.path().join(name)).unwrap();
    }
    spec.ssh_config = Some(temp.path().join("config"));
    spec.known_hosts = Some(temp.path().join("known_hosts"));
    let client = client();
    let mut passwords = 0;
    let session = connect(&client, spec, |request| {
        let reply = match request.kind {
            askpass::Kind::HostKeyConfirm { .. } => "yes",
            askpass::Kind::Password => {
                passwords += 1;
                &password
            }
            _ => {
                unexpected(request);
                return;
            }
        };
        request.respond(Some(reply.to_owned()));
    })
    .await
    .unwrap();
    assert_eq!(passwords, 1);
    disconnect(&session).await;
}

#[tokio::test]
async fn pending_host_prompt_pauses_readiness_deadline() {
    let fixture = Fixture::start();
    let client = client();
    let spec = fixture.spec("b.pub");
    let destination = format!("{}@{}:{}", spec.user, spec.host, spec.port);
    let budget = Duration::from_millis(700);
    let session = within(async {
        tokio::try_join!(client.connect_with_timeout(spec, budget), async {
            let request = client.next_prompt().await.expect("host key prompt");
            assert_eq!(request.destination, destination);
            assert!(matches!(request.kind, askpass::Kind::HostKeyConfirm { .. }));
            tokio::time::sleep(budget * 2).await;
            request.respond(Some("yes".into()));
            Ok(())
        })
    })
    .await
    .0;
    disconnect(&session).await;
}

async fn in_progress_download(
    fixture: &Fixture,
    session: &Session,
) -> (
    PathBuf,
    Arc<AtomicBool>,
    tokio::task::JoinHandle<Result<(), Error>>,
) {
    let source = fixture.path("large");
    File::create(&source)
        .unwrap()
        .set_len(64 * 1024 * 1024)
        .unwrap();
    let partial = fixture.path("partial");
    let cancel = Arc::new(AtomicBool::new(false));
    let (started, ready) = async_channel::bounded(1);
    let download = tokio::spawn({
        let session = session.clone();
        let partial = partial.clone();
        let cancel = cancel.clone();
        async move {
            session
                .download(
                    source,
                    partial,
                    move |_| {
                        let _ = started.try_send(());
                        // Keep the transfer in flight without relying on link throughput.
                        thread::sleep(Duration::from_millis(2));
                    },
                    cancel,
                )
                .await
        }
    });
    timeout(SHORT_WAIT, ready.recv()).await.unwrap().unwrap();
    (partial, cancel, download)
}

#[tokio::test]
async fn lists_directory_while_download_is_in_progress() {
    let fixture = Fixture::start();
    let client = client();
    let session = trust_first(&client, fixture.spec("b.pub")).await;
    let (_, cancel, download) = in_progress_download(&fixture, &session).await;
    let entries = within(session.list_dir(fixture.temp.path().to_owned())).await;
    assert!(entries.iter().any(|entry| entry.name == "large"));
    assert!(!download.is_finished());
    cancel.store(true, Relaxed);
    assert!(matches!(download.await.unwrap(), Err(Error::Cancelled)));
    disconnect(&session).await;
}

#[tokio::test]
async fn disconnect_cancels_download_and_reaps_ssh_children() {
    let fixture = Fixture::start();
    let client = client();
    let session = trust_first(&client, fixture.spec("b.pub")).await;
    let (partial, cancel, download) = in_progress_download(&fixture, &session).await;
    disconnect(&session).await;
    assert!(cancel.load(Relaxed));
    assert!(matches!(download.await.unwrap(), Err(Error::Cancelled)));
    assert!(!partial.exists());
    assert!(ssh_children(&fixture).is_empty());
}

#[tokio::test]
async fn client_shutdown_reaps_ssh_while_waiting_for_askpass() {
    let fixture = Fixture::start();
    let client = client();
    let spec = fixture.spec("b.pub");
    within(async {
        tokio::try_join!(
            async {
                assert!(matches!(client.connect(spec).await, Err(Error::Cancelled)));
                Ok(())
            },
            async {
                let request = client.next_prompt().await.expect("host key prompt");
                client.shutdown().await;
                assert!(!request.is_pending());
                assert!(ssh_children(&fixture).is_empty());
                Ok(())
            }
        )
    })
    .await;
}

#[tokio::test]
async fn cancel_connect_reaps_ssh_before_readiness_timeout() {
    let temp = tempfile::Builder::new()
        .prefix("vela-cancel-")
        .tempdir_in("/tmp")
        .unwrap();
    let config = temp.path().join("config");
    let known_hosts = temp.path().join("known_hosts");
    File::create(&config).unwrap();
    File::create(&known_hosts).unwrap();

    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let (accepted_tx, accepted_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let held = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(25);
        let mut stream = None;
        while stream.is_none() && Instant::now() < deadline {
            match listener.accept() {
                Ok((accepted, _)) => {
                    stream = Some(accepted);
                    let _ = accepted_tx.send(());
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
        let _ = release_rx.recv_timeout(Duration::from_secs(15));
        drop(stream);
    });

    let mut spec = ConnectionSpec::new("127.0.0.1".into(), port, "test".into(), Auth::Password);
    spec.ssh_config = Some(config);
    spec.known_hosts = Some(known_hosts.clone());
    let marker = format!("UserKnownHostsFile={}", known_hosts.display());

    let client = client();
    let cancel = ConnectCancel::new();
    let connection =
        client.connect_with_timeout_and_cancel(spec, Duration::from_secs(30), cancel.clone());
    tokio::pin!(connection);

    let deadline = Instant::now() + Duration::from_secs(20);
    let mut accepted = false;
    let mut early = None;
    while Instant::now() < deadline {
        if !accepted && accepted_rx.try_recv().is_ok() {
            accepted = true;
        }
        if accepted && !ssh_using(&marker).is_empty() {
            break;
        }
        tokio::select! {
            result = &mut connection => {
                early = Some(result.map(|_| "session"));
                break;
            }
            _ = tokio::time::sleep(Duration::from_millis(100)) => {}
        }
    }
    assert!(early.is_none(), "connect finished early: {early:?}");
    assert!(
        !ssh_using(&marker).is_empty(),
        "ssh never started for the stalled listener; marker {marker:?}; processes {}",
        String::from_utf8_lossy(&checked(Command::new("ps").args(["-axo", "pid=,command="])))
    );

    cancel.cancel();
    let started = Instant::now();
    let result = timeout(Duration::from_secs(8), &mut connection)
        .await
        .expect("cancelled connect did not finish within 8 s");
    assert!(started.elapsed() < Duration::from_secs(8));
    assert!(
        matches!(result, Err(Error::Cancelled)),
        "expected Cancelled, got another result"
    );

    let deadline = Instant::now() + Duration::from_secs(5);
    while !ssh_using(&marker).is_empty() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        ssh_using(&marker).is_empty(),
        "ssh survived cancellation: {:?}",
        ssh_using(&marker)
    );

    let _ = release_tx.send(());
    held.join().unwrap();
    client.shutdown().await;
}

use vela_core::transfer::{
    Answer, Choice, Direction, Event, ItemResult, Job, Spec, Status, Summary,
};

async fn enqueue(
    session: &Session,
    direction: Direction,
    sources: Vec<PathBuf>,
    destination: PathBuf,
) -> Job {
    within(session.enqueue_transfer(Spec {
        direction,
        sources,
        destination,
    }))
    .await
}

async fn event(job: &Job) -> Event {
    timeout(CONNECT_WAIT, job.events.recv())
        .await
        .expect("job stalled")
        .expect("job closed")
}

async fn collect(job: &Job, answers: &[Answer]) -> (Summary, Vec<ItemResult>) {
    let mut answers = answers.iter();
    let mut items = Vec::new();
    loop {
        match event(job).await {
            Event::Conflict(request) => {
                request.answer(*answers.next().expect("unexpected conflict"))
            }
            Event::Item { result, .. } => items.push(result),
            Event::Finished(summary) => {
                assert!(answers.next().is_none(), "expected another conflict");
                return (summary, items);
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn finder_staging_preserves_nested_files_mtimes_and_exact_names() {
    let fixture = Fixture::start();
    let client = client();
    let session = trust_first(&client, fixture.spec("b.pub")).await;
    let remote = fixture.path("carpeta # ñ");
    let nested = remote.join("más # dentro");
    let top_file = fixture.path("suelto # ñ.txt");
    let staging = fixture.path("staging");
    let mtime = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_123);
    fs::create_dir_all(&nested).unwrap();
    let nested_file = nested.join("archivo # ñ.txt");
    for path in [&top_file, &nested_file] {
        fs::write(path, path.file_name().unwrap().as_encoded_bytes()).unwrap();
    }
    for path in [&top_file, &nested_file, &nested, &remote] {
        File::open(path).unwrap().set_modified(mtime).unwrap();
    }
    let roots = vec![top_file.clone(), remote.clone(), nested_file.clone()];
    let job = within(session.enqueue_staging(roots.clone(), staging.clone(), 1_000)).await;
    let (summary, _) = collect(&job, &[]).await;
    assert_eq!(summary.status, Status::Completed);
    assert_eq!(summary.copied, 2);

    let staged_root = staging.join(remote.file_name().unwrap());
    let staged_nested = staged_root.join(nested.file_name().unwrap());
    for (original, staged) in [
        (&top_file, staging.join(top_file.file_name().unwrap())),
        (
            &nested_file,
            staged_nested.join(nested_file.file_name().unwrap()),
        ),
    ] {
        assert_eq!(sha256(&staged), sha256(original));
        let info = fs::metadata(staged).unwrap();
        assert_eq!(info.modified().unwrap(), mtime);
        assert_eq!(info.mode() & 0o777, 0o600);
    }
    for (directory, children) in [(&staging, 2), (&staged_root, 1), (&staged_nested, 1)] {
        assert_eq!(fs::read_dir(directory).unwrap().count(), children);
    }
    for directory in [&staged_root, &staged_nested] {
        let meta = fs::metadata(directory).unwrap();
        assert_eq!(meta.mode() & 0o777, 0o700);
        assert_eq!(meta.modified().unwrap(), mtime);
    }

    let refused = fixture.path("refused");
    let job = within(session.enqueue_staging(roots, refused.clone(), 1)).await;
    let mut size = None;
    loop {
        match event(&job).await {
            Event::SizeLimit(bytes) => size = Some(bytes),
            Event::Finished(summary) => {
                assert_eq!(summary.status, Status::Error);
                assert_eq!(size, Some(summary.totals.bytes));
                break;
            }
            _ => {}
        }
    }
    assert!(!refused.exists());
    disconnect(&session).await;
}

#[tokio::test]
async fn recursive_queue_round_trip_preserves_content_modes_and_mtimes() {
    let fixture = Fixture::start();
    let client = client();
    let session = trust_first(&client, fixture.spec("b.pub")).await;
    let source = fixture.path("origen");
    let remote = fixture.path("remoto");
    let download = fixture.path("descarga");
    fs::create_dir_all(source.join("anidada/vacía")).unwrap();

    const FILES: [&str; 3] = ["anidada/espacio # ñ", "0 bytes", "mañána.txt"];
    let mtime = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_123);
    for (index, name) in FILES.iter().enumerate() {
        let path = source.join(name);
        fs::write(&path, vec![index as u8; if index == 1 { 0 } else { 73 }]).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640 + index as u32)).unwrap();
        File::open(&path).unwrap().set_modified(mtime).unwrap();
    }
    symlink(FILES[0], source.join("archivo enlace")).unwrap();
    symlink("anidada", source.join("carpeta enlace")).unwrap();
    symlink("no existe", source.join("roto")).unwrap();

    let job = enqueue(
        &session,
        Direction::Upload,
        vec![source.clone()],
        remote.clone(),
    )
    .await;
    let (summary, results) = collect(&job, &[]).await;
    assert_eq!(summary.status, Status::Completed, "{results:?}");
    assert_eq!(summary.totals.files, 4);
    assert_eq!(summary.totals.bytes, 219);
    assert_eq!(summary.copied, 4);
    assert_eq!(summary.skipped, 2);
    assert!(results.contains(&ItemResult::Skipped("Skipped: link to a folder".into())));
    assert!(results.contains(&ItemResult::Skipped("Skipped: broken link".into())));
    let remote = remote.join("origen");
    symlink(FILES[0], remote.join("enlace remoto")).unwrap();
    symlink("anidada", remote.join("carpeta enlace")).unwrap();
    symlink("no existe", remote.join("roto")).unwrap();

    let job = enqueue(
        &session,
        Direction::Download,
        vec![remote.clone()],
        download.clone(),
    )
    .await;
    let (summary, results) = collect(&job, &[]).await;
    assert_eq!(summary.status, Status::Completed, "{results:?}");
    assert_eq!((summary.copied, summary.skipped), (5, 2));
    let probe = fixture.path("umask-probe");
    fs::write(&probe, b"").unwrap();
    let umask = 0o666 & !(fs::metadata(&probe).unwrap().mode() & 0o777);
    let download = download.join("origen");
    for path in [&remote, &download] {
        assert!(path.join("anidada/vacía").is_dir());
        for (index, name) in FILES.iter().enumerate() {
            let file = path.join(name);
            assert_eq!(sha256(&file), sha256(&source.join(name)));
            let meta = fs::metadata(&file).unwrap();
            assert_eq!(meta.modified().unwrap(), mtime);
            let source_mode = 0o640 + index as u32;
            let expected_mode = if path == &download {
                ((source_mode & 0o755) & !umask) | 0o600
            } else {
                source_mode
            };
            assert_eq!(meta.mode() & 0o777, expected_mode);
        }
        let copy = path.join("archivo enlace");
        assert!(fs::symlink_metadata(&copy).unwrap().is_file());
        assert_eq!(sha256(&copy), sha256(&source.join(FILES[0])));
        assert_eq!(fs::metadata(copy).unwrap().modified().unwrap(), mtime);
    }
    assert!(!download.join("carpeta enlace").exists());
    assert!(!download.join("roto").is_symlink());
    assert!(
        fs::symlink_metadata(download.join("enlace remoto"))
            .unwrap()
            .is_file()
    );
    assert_eq!(
        sha256(&download.join("enlace remoto")),
        sha256(&source.join(FILES[0]))
    );
    disconnect(&session).await;
}

#[tokio::test]
async fn queued_pipelines_preserve_file_order_and_payload() {
    let fixture = Fixture::start();
    let client = client();
    let session = trust_first(&client, fixture.spec("b.pub")).await;
    let source = fixture.path("source");
    let remote = fixture.path("remote");
    let local = fixture.path("local");
    fs::create_dir(&source).unwrap();
    let names = ["a", "b", "large", "z"];
    for (i, name) in names.iter().enumerate() {
        let size = if *name == "large" { 1_003_123 } else { 8193 };
        let bytes: Vec<_> = (0..size)
            .map(|offset| ((offset / 113 + i) % 251) as u8)
            .collect();
        fs::write(source.join(name), bytes).unwrap();
    }
    for (direction, from, to) in [
        (Direction::Upload, source.clone(), remote.clone()),
        (Direction::Download, remote.join("source"), local.clone()),
    ] {
        let job = enqueue(&session, direction, vec![from], to.clone()).await;
        let mut index = 0;
        let mut active = None;
        let mut bytes = 0;
        loop {
            match event(&job).await {
                Event::File { index: next, path } => {
                    assert!(active.is_none());
                    assert_eq!(next, index + 1);
                    assert_eq!(path.file_name().unwrap(), names[index]);
                    active = Some(path);
                    index = next;
                }
                Event::Progress { bytes: done } => {
                    assert!(done >= bytes);
                    bytes = done;
                }
                Event::Item {
                    source,
                    result: ItemResult::Copied,
                    ..
                } => {
                    assert_eq!(active.take().unwrap(), source);
                }
                Event::Finished(summary) => {
                    assert_eq!(summary.status, Status::Completed);
                    assert_eq!(summary.copied, names.len());
                    assert_eq!(bytes, summary.totals.bytes);
                    break;
                }
                _ => {}
            }
        }
        let copied = to.join("source");
        assert_eq!(fs::read_dir(&copied).unwrap().count(), names.len());
        for name in names {
            assert_eq!(sha256(&copied.join(name)), sha256(&source.join(name)));
        }
    }
    disconnect(&session).await;
}

#[tokio::test]
async fn queued_conflicts_overwrite_skip_rename_apply_to_all_and_cancel() {
    let fixture = Fixture::start();
    let client = client();
    let session = trust_first(&client, fixture.spec("b.pub")).await;
    let source = fixture.path("local");
    let remote = fixture.path("remote");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&remote).unwrap();
    let sources: Vec<_> = ["a.txt", "b.txt"]
        .into_iter()
        .map(|name| {
            fs::write(source.join(name), b"new").unwrap();
            fs::write(remote.join(name), b"old contents").unwrap();
            source.join(name)
        })
        .collect();
    fs::write(remote.join("a (1).txt"), b"occupied").unwrap();
    let a = remote.join("a.txt");
    fs::set_permissions(&a, fs::Permissions::from_mode(0o704)).unwrap();
    let before = fs::metadata(&a).unwrap();

    for (choice, status, copied) in [
        (Choice::Skip, Status::Completed, 0),
        (Choice::Rename, Status::Completed, 2),
        (Choice::Cancel, Status::Cancelled, 0),
        (Choice::Overwrite, Status::Completed, 2),
    ] {
        let job = enqueue(&session, Direction::Upload, sources.clone(), remote.clone()).await;
        let (summary, items) = collect(
            &job,
            &[Answer {
                choice,
                apply_to_all: true,
            }],
        )
        .await;
        assert_eq!(
            (summary.status, summary.copied),
            (status, copied),
            "{items:?}"
        );
        let expected: &[u8] = if choice == Choice::Overwrite {
            b"new"
        } else {
            b"old contents"
        };
        assert_eq!(fs::read(&a).unwrap(), expected);
    }
    assert_eq!(fs::read(remote.join("a (2).txt")).unwrap(), b"new");
    assert_eq!(fs::read(remote.join("b (1).txt")).unwrap(), b"new");
    let after = fs::metadata(&a).unwrap();
    assert_eq!(
        (before.ino(), before.mode(), before.uid()),
        (after.ino(), after.mode(), after.uid())
    );

    fs::write(&sources[0], b"old local file").unwrap();
    fs::set_permissions(&sources[0], fs::Permissions::from_mode(0o4604)).unwrap();
    let job = enqueue(&session, Direction::Download, vec![a], source).await;
    loop {
        if let Event::Conflict(request) = event(&job).await {
            assert_eq!(
                (request.source.size, request.existing.size),
                (Some(3), Some(14))
            );
            assert!(request.source.mtime.is_some() && request.existing.mtime.is_some());
            request.answer(Answer {
                choice: Choice::Overwrite,
                apply_to_all: false,
            });
            break;
        }
    }
    let (summary, results) = collect(&job, &[]).await;
    assert_eq!(summary.status, Status::Completed, "{results:?}");
    assert_eq!(fs::read(&sources[0]).unwrap(), b"new");
    assert_eq!(fs::metadata(&sources[0]).unwrap().mode() & 0o7777, 0o604);
    disconnect(&session).await;
}

#[tokio::test]
async fn queued_cancellation_cleans_parts_and_keeps_completed_files() {
    let fixture = Fixture::start();
    let client = client();
    let session = trust_first(&client, fixture.spec("b.pub")).await;
    let source = fixture.path("source");
    let dest = fixture.path("dest");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&dest).unwrap();
    let small = source.join("a-small");
    let large = source.join("b-large");
    fs::write(&small, b"complete").unwrap();
    File::create(&large)
        .unwrap()
        .set_len(100 * 1024 * 1024)
        .unwrap();

    for (direction, overwrite) in [
        (Direction::Upload, false),
        (Direction::Download, false),
        (Direction::Upload, true),
        (Direction::Download, true),
    ] {
        if overwrite {
            fs::write(dest.join("b-large"), b"original").unwrap();
        }
        let job = enqueue(
            &session,
            direction,
            vec![small.clone(), large.clone()],
            dest.clone(),
        )
        .await;
        loop {
            match event(&job).await {
                Event::Conflict(request) => request.answer(Answer {
                    choice: Choice::Overwrite,
                    apply_to_all: false,
                }),
                Event::Progress { bytes } if bytes > 8 => {
                    assert!(bytes < 100 * 1024 * 1024, "finished before cancellation");
                    job.cancel.cancel();
                    break;
                }
                Event::Finished(summary) => panic!("job ended early: {summary:?}"),
                _ => {}
            }
        }
        let (summary, results) = collect(&job, &[]).await;
        assert_eq!(
            (summary.status, summary.copied),
            (Status::Cancelled, 1),
            "{results:?}"
        );
        if overwrite {
            let overwritten = dest.join("b-large");
            if direction == Direction::Upload {
                assert!(
                    results
                        .iter()
                        .any(|result| matches!(result, ItemResult::Incomplete(_))),
                    "{results:?}"
                );
                assert!(overwritten.exists());
            } else {
                assert_eq!(fs::read(&overwritten).unwrap(), b"original");
            }
            fs::remove_file(overwritten).unwrap();
        }
        assert!(!dest.join(".b-large.vela-part").exists());
        assert!(!dest.join("b-large.vela-part").exists());
        assert!(!dest.join("b-large").exists());
        assert_eq!(fs::read(dest.join("a-small")).unwrap(), b"complete");
        fs::remove_file(dest.join("a-small")).unwrap();
        assert!(within(session.list_dir(dest.clone())).await.is_empty());
    }
    disconnect(&session).await;
}

async fn relay_sessions(fixture: &Fixture, client: &Client) -> (Session, Session) {
    let mut spec = fixture.spec("b.pub");
    spec.server_id = Some("from".into());
    let from = trust_first(client, spec.clone()).await;
    spec.server_id = Some("to".into());
    let to = connect(client, spec, unexpected).await.unwrap();
    assert!(!from.same_connection(&to));
    (from, to)
}

#[tokio::test]
async fn relay_copies_a_file_and_nested_tree_with_metadata() {
    let fixture = Fixture::start();
    let client = client();
    let (from, to) = relay_sessions(&fixture, &client).await;
    let tree = fixture.path("tree");
    let loose = fixture.path("loose");
    let nested = tree.join("nested");
    let file = nested.join("file");
    let dest = fixture.path("dest");
    let mtime = std::time::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    fs::create_dir_all(&nested).unwrap();
    fs::write(&file, vec![42; 180_009]).unwrap();
    fs::write(&loose, b"").unwrap();
    for (path, mode) in [
        (&file, 0o640),
        (&loose, 0o644),
        (&nested, 0o750),
        (&tree, 0o755),
    ] {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        File::open(path).unwrap().set_modified(mtime).unwrap();
    }

    let job = within(to.enqueue_relay(
        from.clone(),
        vec![loose.clone(), tree.clone()],
        dest.clone(),
    ))
    .await;
    let (summary, results) = collect(&job, &[]).await;
    assert_eq!(
        (
            summary.status,
            summary.copied,
            summary.totals.files,
            summary.totals.bytes
        ),
        (Status::Completed, 2, 2, 180_009),
        "{results:?}"
    );
    for path in [file, loose] {
        let copied = dest.join(path.strip_prefix(fixture.temp.path()).unwrap());
        assert_eq!(sha256(&copied), sha256(&path));
        assert_eq!(fs::metadata(copied).unwrap().modified().unwrap(), mtime);
    }
    for (path, mode) in [
        ("tree/nested/file", 0o640),
        ("loose", 0o644),
        ("tree/nested", 0o750),
        ("tree", 0o755),
    ] {
        let info = fs::metadata(dest.join(path)).unwrap();
        assert_eq!(info.mode() & 0o777, mode);
        assert_eq!(info.modified().unwrap(), mtime);
    }
    disconnect(&from).await;
    disconnect(&to).await;
}

#[tokio::test]
async fn relay_uses_destination_conflict_policy_and_preserves_the_source() {
    let fixture = Fixture::start();
    let client = client();
    let (from, to) = relay_sessions(&fixture, &client).await;
    let source = fixture.path("file.txt");
    let dest = fixture.path("dest");
    fs::create_dir(&dest).unwrap();
    fs::write(&source, b"source contents").unwrap();
    let target = dest.join("file.txt");
    fs::write(&target, b"original target").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o604)).unwrap();

    for (choice, status, copied) in [
        (Choice::Skip, Status::Completed, 0),
        (Choice::Rename, Status::Completed, 1),
        (Choice::Cancel, Status::Cancelled, 0),
        (Choice::Overwrite, Status::Completed, 1),
    ] {
        let job = within(to.enqueue_relay(from.clone(), vec![source.clone()], dest.clone())).await;
        let (summary, items) = collect(
            &job,
            &[Answer {
                choice,
                apply_to_all: false,
            }],
        )
        .await;
        assert_eq!(
            (summary.status, summary.copied),
            (status, copied),
            "{items:?}"
        );
        let expected: &[u8] = if choice == Choice::Overwrite {
            b"source contents"
        } else {
            b"original target"
        };
        assert_eq!(fs::read(&target).unwrap(), expected);
    }
    assert_eq!(
        fs::read(dest.join("file (1).txt")).unwrap(),
        b"source contents"
    );
    assert_eq!(fs::metadata(target).unwrap().mode() & 0o777, 0o604);
    assert_eq!(fs::read(&source).unwrap(), b"source contents");
    disconnect(&from).await;
    disconnect(&to).await;
}

#[tokio::test]
async fn cancelled_relay_removes_the_partial_and_keeps_the_existing_target() {
    let fixture = Fixture::start();
    let client = client();
    let (from, to) = relay_sessions(&fixture, &client).await;
    let source = fixture.path("large");
    let dest = fixture.path("dest");
    let size = 100 * 1024 * 1024;
    File::create(&source).unwrap().set_len(size).unwrap();
    fs::create_dir(&dest).unwrap();
    let target = dest.join("large");
    fs::write(&target, b"original target").unwrap();

    let job = within(to.enqueue_relay(from.clone(), vec![source], dest.clone())).await;
    loop {
        match event(&job).await {
            Event::Conflict(request) => request.answer(Answer {
                choice: Choice::Overwrite,
                apply_to_all: false,
            }),
            Event::Progress { bytes } if bytes > 0 => {
                assert!(bytes < size, "finished before cancellation");
                assert_eq!(fs::read(&target).unwrap(), b"original target");
                job.cancel.cancel();
                break;
            }
            Event::Finished(summary) => panic!("job ended early: {summary:?}"),
            _ => {}
        }
    }
    let (summary, items) = collect(&job, &[]).await;
    assert_eq!(
        (summary.status, summary.copied),
        (Status::Cancelled, 0),
        "{items:?}"
    );
    assert_eq!(fs::read(&target).unwrap(), b"original target");
    assert_eq!(fs::read_dir(dest).unwrap().count(), 1);
    disconnect(&from).await;
    disconnect(&to).await;
}

/// Kills the connection's `ssh` processes once the job has moved some bytes,
/// answering conflicts with Overwrite, and returns every event result until the
/// job ends. A dead connection may end it without a summary.
async fn lose_connection(session: &Session, job: &Job, size: u64) -> Option<Status> {
    let mut status = None;
    while let Ok(event) = timeout(CONNECT_WAIT, job.events.recv())
        .await
        .expect("job stalled")
    {
        match event {
            Event::Conflict(request) => request.answer(Answer {
                choice: Choice::Overwrite,
                apply_to_all: false,
            }),
            Event::Progress { bytes } if bytes > 1024 && !session.is_closed() => {
                assert!(bytes < size, "finished before the connection was lost");
                for pid in session.process_ids() {
                    let _ = Command::new("kill")
                        .args(["-9", &pid.to_string()])
                        .stderr(Stdio::null())
                        .status();
                }
                within(async {
                    session.closed().await;
                    Ok(())
                })
                .await;
            }
            Event::Finished(summary) => status = Some(summary.status),
            _ => {}
        }
    }
    status
}

#[tokio::test]
async fn a_retry_replaces_only_the_partial_its_own_transfer_left() {
    let fixture = Fixture::start();
    let client = client();
    let size = 200 * 1024 * 1024;
    let (first, second) = (fixture.path("a-large"), fixture.path("b-foreign"));
    let dest = fixture.path("dest");
    File::create(&first).unwrap().set_len(size).unwrap();
    fs::write(&second, b"mine").unwrap();
    fs::create_dir(&dest).unwrap();
    // Someone else's upload of the same name is in progress.
    fs::write(dest.join(".b-foreign.vela-part"), b"theirs").unwrap();

    let session = trust_first(&client, fixture.spec("b.pub")).await;
    let spec = Spec {
        direction: Direction::Upload,
        sources: vec![first.clone(), second],
        destination: dest.clone(),
    };
    let job = within(session.enqueue_transfer(spec.clone())).await;
    let status = lose_connection(&session, &job, size).await;
    assert_ne!(status, Some(Status::Completed));
    let part = dest.join(".a-large.vela-part");
    assert!(part.exists(), "the lost connection left its partial file");
    assert!(!dest.join("a-large").exists());

    let session = connect(&client, fixture.spec("b.pub"), unexpected)
        .await
        .unwrap();
    let job = within(session.retry_transfer(spec, None, job.leftovers)).await;
    let (summary, items) = collect(&job, &[]).await;
    assert_eq!(
        (summary.status, summary.copied, summary.errors),
        (Status::CompletedWithErrors, 1, 1),
        "{items:?}"
    );
    assert_eq!(sha256(&dest.join("a-large")), sha256(&first));
    assert!(!part.exists());
    assert_eq!(
        fs::read(dest.join(".b-foreign.vela-part")).unwrap(),
        b"theirs"
    );
    assert!(!dest.join("b-foreign").exists());
    disconnect(&session).await;
}

#[tokio::test]
async fn a_retry_asks_about_a_file_it_left_truncated_despite_skip_all() {
    let fixture = Fixture::start();
    let client = client();
    let size = 200 * 1024 * 1024;
    let (kept, large) = (fixture.path("a-kept"), fixture.path("b-large"));
    let dest = fixture.path("dest");
    fs::write(&kept, b"new").unwrap();
    File::create(&large).unwrap().set_len(size).unwrap();
    fs::create_dir(&dest).unwrap();
    fs::write(dest.join("b-large"), b"original").unwrap();

    let session = trust_first(&client, fixture.spec("b.pub")).await;
    let mut spec = Spec {
        direction: Direction::Upload,
        sources: vec![large.clone()],
        destination: dest.clone(),
    };
    let job = within(session.enqueue_transfer(spec.clone())).await;
    lose_connection(&session, &job, size).await;
    assert!(fs::metadata(dest.join("b-large")).unwrap().len() < size);

    let session = connect(&client, fixture.spec("b.pub"), unexpected)
        .await
        .unwrap();
    fs::write(dest.join("a-kept"), b"edited meanwhile").unwrap();
    spec.sources.insert(0, kept);
    let job = within(session.retry_transfer(spec, None, job.leftovers)).await;
    let mut asked = Vec::new();
    let summary = loop {
        match event(&job).await {
            Event::Conflict(request) => {
                asked.push(request.incomplete);
                let choice = if request.incomplete {
                    Choice::Overwrite
                } else {
                    Choice::Skip
                };
                request.answer(Answer {
                    choice,
                    apply_to_all: true,
                });
            }
            Event::Finished(summary) => break summary,
            _ => {}
        }
    };
    assert_eq!(asked, [false, true]);
    assert_eq!(
        (summary.status, summary.copied, summary.skipped),
        (Status::Completed, 1, 1)
    );
    assert_eq!(fs::read(dest.join("a-kept")).unwrap(), b"edited meanwhile");
    assert_eq!(sha256(&dest.join("b-large")), sha256(&large));
    disconnect(&session).await;
}

#[tokio::test]
async fn overwriting_a_file_with_itself_keeps_its_content() {
    let fixture = Fixture::start();
    let session = trust_first(&client(), fixture.spec("b.pub")).await;
    let content: Vec<u8> = (0..3_000_000u32).map(|n| (n % 251) as u8).collect();
    let file = fixture.path("same");
    fs::write(&file, &content).unwrap();
    for direction in [Direction::Upload, Direction::Download] {
        let job = within(session.enqueue_transfer(Spec {
            direction,
            sources: vec![file.clone()],
            destination: file.parent().unwrap().to_owned(),
        }))
        .await;
        let summary = loop {
            match event(&job).await {
                Event::Conflict(request) => request.answer(Answer {
                    choice: Choice::Overwrite,
                    apply_to_all: false,
                }),
                Event::Finished(summary) => break summary,
                _ => {}
            }
        };
        assert_eq!((summary.status, summary.copied), (Status::Completed, 1));
        assert!(fs::read(&file).unwrap() == content, "{direction:?}");
    }
    disconnect(&session).await;
}

#[tokio::test]
async fn a_relay_that_loses_its_source_fails_and_can_be_retried() {
    let fixture = Fixture::start();
    let client = client();
    let (from, to) = relay_sessions(&fixture, &client).await;
    let size = 200 * 1024 * 1024;
    let source = fixture.path("large");
    let dest = fixture.path("dest");
    File::create(&source).unwrap().set_len(size).unwrap();
    let job = within(to.enqueue_relay(from.clone(), vec![source.clone()], dest.clone())).await;
    assert_eq!(
        lose_connection(&from, &job, size).await,
        Some(Status::Error)
    );
    assert!(!dest.join("large").exists());

    let mut spec = fixture.spec("b.pub");
    spec.server_id = Some("from".into());
    let from = connect(&client, spec, unexpected).await.unwrap();
    let spec = Spec {
        direction: Direction::Relay,
        sources: vec![source.clone()],
        destination: dest.clone(),
    };
    assert!(
        to.retry_transfer(spec.clone(), None, job.leftovers.clone())
            .await
            .is_err(),
        "a relay without its source"
    );
    let job = within(to.retry_transfer(spec, Some(from.clone()), job.leftovers)).await;
    let (summary, items) = collect(&job, &[]).await;
    assert_eq!(summary.status, Status::Completed, "{items:?}");
    assert_eq!(sha256(&dest.join("large")), sha256(&source));
    assert_eq!(fs::read_dir(dest).unwrap().count(), 1);
    disconnect(&from).await;
    disconnect(&to).await;
}

#[tokio::test]
async fn queue_continues_after_a_source_cannot_be_read() {
    let fixture = Fixture::start();
    let client = client();
    let session = trust_first(&client, fixture.spec("b.pub")).await;
    let blocked = fixture.path("a-blocked");
    let readable = fixture.path("b-readable");
    let folder = fixture.path("target");
    fs::write(&blocked, b"blocked").unwrap();
    fs::write(&readable, b"readable").unwrap();
    fs::create_dir(&folder).unwrap();
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0o000)).unwrap();
    let job = enqueue(
        &session,
        Direction::Upload,
        vec![blocked.clone(), readable],
        folder.clone(),
    )
    .await;
    let (summary, results) = collect(&job, &[]).await;
    fs::set_permissions(blocked, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(
        (summary.status, summary.copied, summary.errors),
        (Status::CompletedWithErrors, 1, 1),
        "{results:?}"
    );
    assert!(!folder.join("a-blocked").exists());
    assert_eq!(fs::read(folder.join("b-readable")).unwrap(), b"readable");
    disconnect(&session).await;
}

#[tokio::test]
async fn remote_file_operations_refuse_rename_collision_and_retain_link_target() {
    let fixture = Fixture::start();
    let client = client();
    let session = trust_first(&client, fixture.spec("b.pub")).await;
    let outside = fixture.path("outside");
    let folder = fixture.path("folder");
    let nested = folder.join("nested");
    let renamed = folder.join("renamed");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("keep"), b"safe").unwrap();
    within(session.mkdir(folder.clone())).await;
    within(session.mkdir(nested.clone())).await;
    fs::write(nested.join("file"), b"tree").unwrap();
    symlink(&outside, nested.join("link")).unwrap();
    within(session.rename(nested, renamed.clone())).await;
    let collision = folder.join("collision");
    within(session.mkdir(collision.clone())).await;
    let error = session
        .rename(renamed.clone(), collision)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Io(error) if error.kind() == io::ErrorKind::AlreadyExists));
    assert!(renamed.join("file").exists());
    let sibling = fixture.path("sibling");
    within(session.mkdir(sibling.clone())).await;
    let moved = sibling.join("renamed");
    within(session.rename(renamed.clone(), moved.clone())).await;
    assert!(!renamed.exists());
    assert_eq!(fs::read(moved.join("file")).unwrap(), b"tree");
    assert_eq!(fs::read_link(moved.join("link")).unwrap(), outside);
    symlink(&outside, folder.join("standalone")).unwrap();
    let trailing = PathBuf::from(format!("{}/", folder.join("standalone").display()));
    within(session.remove_tree(trailing)).await;
    within(session.remove_tree(folder.clone())).await;
    within(session.remove_tree(sibling)).await;
    assert!(!folder.exists());
    assert_eq!(fs::read(outside.join("keep")).unwrap(), b"safe");
    disconnect(&session).await;
}

#[tokio::test]
async fn transfer_queue_is_fifo_while_the_session_remains_responsive() {
    let fixture = Fixture::start();
    let client = client();
    let session = trust_first(&client, fixture.spec("b.pub")).await;
    let first = fixture.path("first");
    let second = fixture.path("second");
    let dest = fixture.path("dest");
    fs::create_dir(&dest).unwrap();
    File::create(&first)
        .unwrap()
        .set_len(100 * 1024 * 1024)
        .unwrap();
    fs::write(&second, b"second").unwrap();
    fs::write(dest.join("first"), b"conflict").unwrap();
    let one = enqueue(&session, Direction::Upload, vec![first], dest.clone()).await;
    let two = enqueue(&session, Direction::Upload, vec![second], dest.clone()).await;
    assert!(one.id < two.id);
    assert!(matches!(event(&one).await, Event::Status(Status::Queued)));
    assert!(matches!(
        event(&one).await,
        Event::Status(Status::Preparing)
    ));
    assert!(matches!(event(&one).await, Event::Planned(_)));
    assert!(matches!(event(&one).await, Event::Status(Status::Running)));
    assert!(matches!(event(&one).await, Event::File { .. }));
    let Event::Conflict(conflict) = event(&one).await else {
        panic!("expected conflict");
    };
    assert!(matches!(event(&two).await, Event::Status(Status::Queued)));
    assert!(two.events.try_recv().is_err());
    assert_eq!(within(session.list_dir(dest.clone())).await.len(), 1);
    conflict.answer(Answer {
        choice: Choice::Overwrite,
        apply_to_all: false,
    });
    assert!(matches!(event(&one).await, Event::Progress { .. }));
    assert_eq!(within(session.list_dir(dest.clone())).await.len(), 1);
    assert!(two.events.try_recv().is_err());
    assert_eq!(collect(&one, &[]).await.0.status, Status::Completed);
    assert!(matches!(
        event(&two).await,
        Event::Status(Status::Preparing)
    ));
    assert_eq!(collect(&two, &[]).await.0.status, Status::Completed);
    assert_eq!(fs::read(dest.join("second")).unwrap(), b"second");
    disconnect(&session).await;
}

#[tokio::test]
#[ignore = "loopback benchmark with 100 MiB of traffic in each direction"]
async fn benchmark_transfer_and_directory_listing() {
    let fixture = Fixture::start();
    let client = client();
    let session = trust_first(&client, fixture.spec("b.pub")).await;
    let source = fixture.path("100MiB");
    let remote = fixture.path("remote");
    let local = fixture.path("local");
    let listing = fixture.path("listing");
    for path in [&remote, &local, &listing] {
        fs::create_dir(path).unwrap();
    }
    let mut block = vec![0; 1024 * 1024];
    getrandom::fill(&mut block).unwrap();
    let mut file = File::create(&source).unwrap();
    for _ in 0..100 {
        std::io::Write::write_all(&mut file, &block).unwrap();
    }
    drop((file, block));
    for (direction, source, dest) in [
        (Direction::Upload, source.clone(), remote.clone()),
        (Direction::Download, remote.join("100MiB"), local.clone()),
    ] {
        let start = Instant::now();
        let job = enqueue(&session, direction, vec![source], dest).await;
        let (summary, results) = collect(&job, &[]).await;
        assert_eq!(summary.status, Status::Completed, "{results:?}");
        eprintln!(
            "{direction:?}: {:.2} MB/s",
            summary.totals.bytes as f64 / start.elapsed().as_secs_f64() / 1e6
        );
    }
    assert_eq!(sha256(&source), sha256(&local.join("100MiB")));
    for index in 0..10_000 {
        File::create(listing.join(index.to_string())).unwrap();
    }
    for _ in 0..3 {
        let start = Instant::now();
        assert_eq!(
            within(session.list_dir(listing.clone())).await.len(),
            10_000
        );
        eprintln!(
            "10,000 entries without symlinks: {:.2} ms",
            start.elapsed().as_secs_f64() * 1000.
        );
    }
    disconnect(&session).await;
}

#[tokio::test]
#[ignore = "loopback connection and recursive SFTP performance benchmark"]
async fn benchmark_perf_suite() {
    let fixture = Fixture::start();
    let client = client();
    let spec = fixture.spec("b.pub");
    disconnect(&trust_first(&client, spec.clone()).await).await;
    for _ in 0..5 {
        let start = Instant::now();
        let session = connect(&client, spec.clone(), unexpected).await.unwrap();
        report_perf("ssh_connect", start);
        disconnect(&session).await;
    }

    let session = connect(&client, spec, unexpected).await.unwrap();
    let links = fixture.path("links");
    let source = fixture.path("source");
    let destination = fixture.path("destination");
    for path in [&links, &source, &destination] {
        fs::create_dir(path).unwrap();
    }
    let file = fixture.path("target_file");
    File::create(&file).unwrap();
    for index in 0..100 {
        let target = if index % 2 == 0 { &file } else { &source };
        symlink(target, links.join(index.to_string())).unwrap();
    }
    for _ in 0..3 {
        let start = Instant::now();
        let entries = within(session.list_dir(links.clone())).await;
        report_perf("sftp_symlink_list_100", start);
        assert_eq!(entries.len(), 100);
        assert!(
            entries
                .iter()
                .all(|entry| entry.symlink_target_kind.is_some())
        );
    }

    for dir in 0..20 {
        let path = source.join(dir.to_string());
        fs::create_dir(&path).unwrap();
        for file in 0..20 {
            fs::write(path.join(file.to_string()), [42; 1024]).unwrap();
        }
    }
    let start = Instant::now();
    let job = enqueue(
        &session,
        Direction::Download,
        vec![source.clone()],
        destination.clone(),
    )
    .await;
    let (summary, results) = collect(&job, &[]).await;
    report_perf("sftp_recursive_download_400", start);
    assert_eq!(summary.status, Status::Completed, "{results:?}");
    assert_eq!(summary.totals.bytes, 400 * 1024);
    assert_eq!(
        fs::read(destination.join("source/19/19")).unwrap(),
        [42; 1024]
    );

    let start = Instant::now();
    within(session.remove_tree(source.clone())).await;
    report_perf("sftp_recursive_remove_400", start);
    assert!(!source.exists());
    disconnect(&session).await;
}

fn report_perf(metric: &str, start: Instant) {
    eprintln!(
        "perf {metric} {:.6} ms",
        start.elapsed().as_secs_f64() * 1000.
    );
}

#[tokio::test]
async fn remote_edit_watches_saves_and_preserves_the_remote_inode() {
    use vela_core::edit::{DirectoryWatch, Index, OpenRemote, Schedule, State, Target, Upload};

    let fixture = Fixture::start();
    let client = client();
    let spec = fixture.spec("b.pub");
    let session = trust_first(&client, spec.clone()).await;
    let remote = fixture.path("archivo # ñ.txt");
    fs::write(&remote, b"original\n").unwrap();
    fs::set_permissions(&remote, fs::Permissions::from_mode(0o640)).unwrap();
    let before = fs::metadata(&remote).unwrap();
    let target = Target::new(
        &vela_core::config::Server {
            id: "server".into(),
            name: "Fixture".into(),
            host: spec.host.clone(),
            port: fixture.port,
            user: fixture.user.clone(),
            auth: spec.auth.clone(),
            initial_remote_path: None,
            pinned: false,
            icon: None,
        },
        remote.clone(),
    );
    let config = fixture.path("edit-config");
    let cache = fixture.path("edit-cache");
    let mut index = Index::load(config.clone(), cache.clone()).unwrap();
    let dir = index.directory(&target).unwrap();
    let inspected = within(OpenRemote::inspect(&session, &target)).await;
    let mut edit = within(inspected.open(&session, target.clone(), dir.path())).await;
    index.put(edit.clone()).unwrap();
    let _ = dir.keep();
    assert_eq!(fs::read(&edit.local_path).unwrap(), b"original\n");
    assert_eq!(
        fs::metadata(&edit.local_path).unwrap().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(edit.local_path.parent().unwrap())
            .unwrap()
            .mode()
            & 0o777,
        0o700
    );
    let (mut watcher, events) = DirectoryWatch::new().unwrap();
    watcher.add(&edit.local_path).unwrap();

    // Same scheduler as the desktop path. Wait only until the watched file
    // has been quiet for one debounce interval.
    macro_rules! watched_save {
        () => {{
            timeout(SHORT_WAIT, async {
                let mut schedule = Schedule::default();
                loop {
                    match schedule.delay(Instant::now()) {
                        Some(delay) => {
                            if let Ok(event) = timeout(delay, events.recv()).await {
                                if DirectoryWatch::affects(
                                    &event.unwrap().unwrap(),
                                    &edit.local_path,
                                ) {
                                    schedule.changed(Instant::now());
                                }
                                continue;
                            }
                            assert!(schedule.begin(Instant::now(), false));
                            if let Some(snapshot) = edit.snapshot().unwrap() {
                                break snapshot;
                            }
                            schedule.finish();
                        }
                        None => {
                            if DirectoryWatch::affects(
                                &events.recv().await.unwrap().unwrap(),
                                &edit.local_path,
                            ) {
                                schedule.changed(Instant::now());
                            }
                        }
                    }
                }
            })
            .await
            .unwrap()
        }};
    }
    macro_rules! upload_clean {
        ($index:expr, $connection:expr, $snapshot:expr) => {{
            let Upload::Synced(baseline) =
                within(edit.upload($connection, $snapshot, edit.baseline.remote)).await
            else {
                panic!("unexpected conflict");
            };
            assert_eq!(baseline.sha256.as_bytes(), sha256(&remote));
            assert_eq!(sha256(&remote), sha256(&edit.local_path));
            edit.baseline = baseline;
            edit.state = State::Synced;
            $index.put(edit.clone()).unwrap();
        }};
    }

    fs::write(&edit.local_path, b"in place\n").unwrap();
    upload_clean!(index, &session, watched_save!());
    assert_eq!(fs::metadata(&remote).unwrap().ino(), before.ino());
    assert_eq!(fs::metadata(&remote).unwrap().mode(), before.mode());
    assert_eq!(fs::metadata(&remote).unwrap().uid(), before.uid());

    let replace = edit.local_path.with_file_name("editor-temporary");
    fs::write(&replace, b"atomic rename\n").unwrap();
    fs::rename(&replace, &edit.local_path).unwrap();
    upload_clean!(index, &session, watched_save!());

    let local = edit.local_path.clone();
    let (snapshot, ()) = tokio::join!(async { watched_save!() }, async {
        fs::write(&local, b"quick first\n").unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        fs::write(&local, b"quick final\n").unwrap();
    });
    upload_clean!(index, &session, snapshot);
    assert_eq!(fs::read(&remote).unwrap(), b"quick final\n");
    for bytes in [b"slow first\n".as_slice(), b"slow final\n".as_slice()] {
        tokio::time::sleep(Duration::from_secs(1)).await;
        fs::write(&edit.local_path, bytes).unwrap();
        upload_clean!(index, &session, watched_save!());
        assert_eq!(fs::read(&remote).unwrap(), bytes);
    }

    fs::write(&remote, b"someone else's remote version\n").unwrap();
    fs::write(&edit.local_path, b"my local version\n").unwrap();
    let Upload::Conflict(Some(remote_stamp)) =
        within(edit.upload(&session, watched_save!(), edit.baseline.remote)).await
    else {
        panic!("remote edit went undetected");
    };
    edit.state = State::Conflict;
    index.put(edit.clone()).unwrap();
    assert_eq!(
        fs::read(&remote).unwrap(),
        b"someone else's remote version\n"
    );
    let copy = within(edit.save_remote_copy(&session)).await;
    assert_eq!(copy.file_name().unwrap(), "archivo # ñ (remote).txt");
    assert_eq!(fs::read(&copy).unwrap(), fs::read(&remote).unwrap());
    assert_eq!(fs::read(&edit.local_path).unwrap(), b"my local version\n");
    assert_eq!(index.get(&target).unwrap().state, State::Conflict);
    let Upload::Synced(baseline) =
        within(edit.upload(&session, edit.snapshot().unwrap().unwrap(), remote_stamp)).await
    else {
        panic!("overwrite of the confirmed remote version failed");
    };
    assert_eq!(fs::read(&remote).unwrap(), b"my local version\n");
    edit.baseline = baseline;

    disconnect(&session).await;
    fs::write(&edit.local_path, b"saved offline\n").unwrap();
    let snapshot = watched_save!();
    let result = timeout(
        SHORT_WAIT,
        edit.upload(&session, snapshot, edit.baseline.remote),
    )
    .await
    .unwrap();
    assert!(result.is_err());
    edit.state = State::Pending;
    index.put(edit.clone()).unwrap();
    drop(index);
    drop(watcher);

    let mut index = Index::load(config, cache).unwrap();
    assert_eq!(index.edits(), [edit.clone()]);
    assert_eq!(fs::read(&edit.local_path).unwrap(), b"saved offline\n");
    assert_eq!(fs::read(&remote).unwrap(), b"my local version\n");
    let session = connect(&client, spec, unexpected).await.unwrap();
    upload_clean!(index, &session, edit.snapshot().unwrap().unwrap());
    assert_eq!(fs::read(&remote).unwrap(), b"saved offline\n");
    assert_eq!(index.get(&target).unwrap().state, State::Synced);
    disconnect(&session).await;
}

#[tokio::test]
async fn exec_runs_without_a_caller_tokio_runtime_and_stops_after_disconnect() {
    let fixture = Fixture::start();
    let client = client();
    let spec = fixture.spec("b.pub");
    // The host key is already accepted: askpass won't prompt.
    let host_pub = fs::read_to_string(fixture.path("host.pub")).unwrap();
    fs::write(
        fixture.path("known_hosts"),
        format!("[127.0.0.1]:{} {}\n", fixture.port, host_pub.trim()),
    )
    .unwrap();
    let session = connect(&client, spec, unexpected).await.unwrap();

    // The UI thread has no Tokio reactor: this one uses only
    // futures_lite::block_on.
    let exec_session = session.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = futures_lite::future::block_on(exec_session.exec(
            "printf no-runtime".into(),
            ExecOptions {
                timeout: Duration::from_secs(10),
                max_output_bytes: 4096,
                ..ExecOptions::default()
            },
        ));
        tx.send(result).unwrap();
    });
    let output = timeout(Duration::from_secs(20), async { rx.recv().unwrap() })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(output.stdout, "no-runtime");
    assert_eq!(output.exit_code, Some(0));

    disconnect(&session).await;
    let error = timeout(
        SHORT_WAIT,
        session.exec("printf later".into(), ExecOptions::default()),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert!(
        matches!(&error, Error::Io(source) if source.kind() == io::ErrorKind::BrokenPipe),
        "expected BrokenPipe after disconnecting: {error:?}"
    );
}

/// A userspace TCP proxy that adds one-way latency and an optional byte-rate
/// cap per direction, to emulate a LAN or WAN without privileges.
struct DelayProxy {
    port: u16,
}

impl DelayProxy {
    fn start(target: u16, one_way: Duration, bytes_per_second: Option<u64>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            for client in listener.incoming().flatten() {
                let Ok(server) = TcpStream::connect(("127.0.0.1", target)) else {
                    continue;
                };
                for socket in [&client, &server] {
                    let _ = socket.set_nodelay(true);
                }
                for (from, to) in [
                    (client.try_clone().unwrap(), server.try_clone().unwrap()),
                    (server, client),
                ] {
                    Self::pipe(from, to, one_way, bytes_per_second);
                }
            }
        });
        Self { port }
    }

    fn pipe(
        mut from: TcpStream,
        mut to: TcpStream,
        one_way: Duration,
        bytes_per_second: Option<u64>,
    ) {
        let (send, receive) = std::sync::mpsc::channel::<(Instant, Vec<u8>)>();
        thread::spawn(move || {
            let mut buffer = vec![0; 64 * 1024];
            while let Ok(count) = io::Read::read(&mut from, &mut buffer) {
                if count == 0
                    || send
                        .send((Instant::now() + one_way, buffer[..count].to_vec()))
                        .is_err()
                {
                    break;
                }
            }
        });
        thread::spawn(move || {
            let mut budget = Instant::now();
            while let Ok((due, bytes)) = receive.recv() {
                if let Some(rate) = bytes_per_second {
                    // Serialize the bytes at the capped rate. Deadlines accumulate,
                    // so a late wake-up does not lower the rate.
                    if budget + Duration::from_millis(2) < Instant::now() {
                        budget = Instant::now();
                    }
                    budget += Duration::from_secs_f64(bytes.len() as f64 / rate as f64);
                    thread::sleep(budget.saturating_duration_since(Instant::now()));
                }
                thread::sleep(due.saturating_duration_since(Instant::now()));
                if io::Write::write_all(&mut to, &bytes).is_err() {
                    break;
                }
            }
            let _ = to.shutdown(std::net::Shutdown::Both);
        });
    }
}

fn bench_env<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

fn report_throughput(scenario: &str, operation: &str, bytes: u64, start: Instant) {
    let seconds = start.elapsed().as_secs_f64();
    eprintln!(
        "bench {scenario} {operation} {:.2} MB/s ({bytes} bytes in {seconds:.2} s)",
        bytes as f64 / seconds / 1e6
    );
}

/// Run one queued transfer and verify that it completed.
async fn timed_transfer(
    scenario: &str,
    operation: &str,
    job: Job,
    answers: &[Answer],
    start: Instant,
) {
    let (summary, results) = collect(&job, answers).await;
    assert_eq!(summary.status, Status::Completed, "{results:?}");
    report_throughput(scenario, operation, summary.totals.bytes, start);
}

/// Throughput of the large-file transfer paths against the loopback fixture,
/// optionally behind a latency and rate emulating proxy. Parameters:
/// `VELA_BENCH_MIB` (file size, default 512), `VELA_BENCH_DIR` (a task-owned
/// directory for the generated files, default inside the fixture) and
/// `VELA_BENCH_SCENARIOS` (comma separated `name:rtt_us:mb_per_s`, with `0` for
/// no rate cap; default `loopback:0:0,lan:300:117,wan:10000:117`).
#[tokio::test]
#[ignore = "throughput benchmark; see docs/PERFORMANCE.md"]
async fn benchmark_large_file_throughput() {
    let fixture = Fixture::start();
    let client = client();
    let mib: usize = bench_env("VELA_BENCH_MIB", 512);
    let base = std::env::var_os("VELA_BENCH_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| fixture.path("bench"));
    fs::create_dir_all(&base).unwrap();
    let source = base.join("source.bin");
    let mut block = vec![0; 1024 * 1024];
    getrandom::fill(&mut block).unwrap();
    let mut file = File::create(&source).unwrap();
    for index in 0..mib {
        // Vary the pattern per block while staying cheap to generate.
        block[..8].copy_from_slice(&(index as u64).to_le_bytes());
        io::Write::write_all(&mut file, &block).unwrap();
    }
    // A size that is not a multiple of any request size.
    io::Write::write_all(&mut file, &block[..12_345]).unwrap();
    drop((file, block));
    let expected = sha256(&source);
    let scenarios = std::env::var("VELA_BENCH_SCENARIOS")
        .unwrap_or_else(|_| "loopback:0:0,lan:300:117,wan:10000:117".into());
    for scenario in scenarios.split(',') {
        let mut fields = scenario.split(':');
        let name = fields.next().unwrap();
        let rtt: u64 = fields.next().unwrap().parse().unwrap();
        let rate: u64 = fields.next().unwrap().parse().unwrap();
        let mut spec = fixture.spec("b.pub");
        let _proxy = (rtt != 0 || rate != 0).then(|| {
            let proxy = DelayProxy::start(
                fixture.port,
                Duration::from_micros(rtt / 2),
                (rate != 0).then_some(rate * 1_000_000),
            );
            spec.port = proxy.port;
            proxy
        });
        spec.server_id = Some("from".into());
        let from = trust_first(&client, spec.clone()).await;
        spec.server_id = Some("to".into());
        let to = connect(&client, spec, unexpected).await.unwrap();
        let remote = base.join(format!("{name}-remote"));
        let local = base.join(format!("{name}-local"));
        let relayed = base.join(format!("{name}-relay"));
        for dir in [&remote, &local, &relayed] {
            fs::create_dir_all(dir).unwrap();
        }
        let overwrite = [Answer {
            choice: Choice::Overwrite,
            apply_to_all: false,
        }];

        let start = Instant::now();
        let job = enqueue(
            &from,
            Direction::Upload,
            vec![source.clone()],
            remote.clone(),
        )
        .await;
        timed_transfer(name, "upload", job, &[], start).await;
        assert_eq!(sha256(&remote.join("source.bin")), expected);

        let start = Instant::now();
        let job = enqueue(
            &from,
            Direction::Download,
            vec![remote.join("source.bin")],
            local.clone(),
        )
        .await;
        timed_transfer(name, "download", job, &[], start).await;
        assert_eq!(sha256(&local.join("source.bin")), expected);
        fs::remove_file(local.join("source.bin")).unwrap();

        let start = Instant::now();
        let job = within(to.enqueue_relay(
            from.clone(),
            vec![remote.join("source.bin")],
            relayed.clone(),
        ))
        .await;
        timed_transfer(name, "relay", job, &[], start).await;
        assert_eq!(sha256(&relayed.join("source.bin")), expected);

        let start = Instant::now();
        let job = enqueue(
            &from,
            Direction::Upload,
            vec![source.clone()],
            remote.clone(),
        )
        .await;
        timed_transfer(name, "overwrite", job, &overwrite, start).await;
        assert_eq!(sha256(&remote.join("source.bin")), expected);

        for dir in [&remote, &local, &relayed] {
            fs::remove_dir_all(dir).unwrap();
        }
        disconnect(&from).await;
        disconnect(&to).await;
    }
    fs::remove_file(&source).unwrap();
}

/// Read-only download of an existing file from a real server, using the
/// user's agent and known hosts. Set `VELA_BENCH_HOST`, `VELA_BENCH_USER`,
/// `VELA_BENCH_IDENTITY` (public key file), `VELA_BENCH_REMOTE_FILE`,
/// `VELA_BENCH_KNOWN_HOSTS` and `VELA_BENCH_DIR`; optionally
/// `VELA_BENCH_PORT` and `VELA_BENCH_AGENT`. Nothing is written to the server.
#[tokio::test]
#[ignore = "downloads from a real server; see docs/PERFORMANCE.md"]
async fn benchmark_external_download() {
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is required"));
    let mut spec = ConnectionSpec::new(
        var("VELA_BENCH_HOST"),
        bench_env("VELA_BENCH_PORT", 22),
        var("VELA_BENCH_USER"),
        Auth::Agent {
            identity_pub: var("VELA_BENCH_IDENTITY").into(),
            agent_socket: std::env::var_os("VELA_BENCH_AGENT").map(PathBuf::from),
        },
    );
    spec.known_hosts = Some(var("VELA_BENCH_KNOWN_HOSTS").into());
    let client = client();
    let session = connect(&client, spec, |request| {
        panic!("unexpected prompt: {:?}", request.kind)
    })
    .await
    .unwrap();
    let local = PathBuf::from(var("VELA_BENCH_DIR"));
    fs::create_dir_all(&local).unwrap();
    let start = Instant::now();
    let job = enqueue(
        &session,
        Direction::Download,
        vec![var("VELA_BENCH_REMOTE_FILE").into()],
        local.clone(),
    )
    .await;
    let (summary, results) = collect(&job, &[]).await;
    assert_eq!(summary.status, Status::Completed, "{results:?}");
    report_throughput("external", "download", summary.totals.bytes, start);
    disconnect(&session).await;
}

fn patterned_file(path: &Path, size: usize, seed: usize) {
    let bytes: Vec<u8> = (0..size)
        .map(|offset| ((offset / 7 + offset / 4099 + seed) % 253) as u8)
        .collect();
    fs::write(path, bytes).unwrap();
}

/// Every large-file path against sizes around the 255 KiB request size of
/// OpenSSH, the pipeline threshold and several windows.
#[tokio::test]
async fn large_file_paths_round_trip_at_request_boundaries() {
    const REQUEST: usize = 255 * 1024;
    let fixture = Fixture::start();
    let client = client();
    let (from, to) = relay_sessions(&fixture, &client).await;
    let source = fixture.path("source");
    fs::create_dir(&source).unwrap();
    let sizes = [
        0,
        1,
        100,
        REQUEST - 1,
        REQUEST,
        REQUEST + 1,
        256 * 1024,
        512 * 1024 + 1,
        3 * REQUEST + 12_345,
        40 * REQUEST + 7,
    ];
    for (seed, size) in sizes.into_iter().enumerate() {
        patterned_file(&source.join(format!("f{size}")), size, seed);
    }
    let same = |left: &Path, right: &Path| {
        for size in sizes {
            let name = format!("f{size}");
            assert_eq!(
                fs::metadata(left.join(&name)).unwrap().len(),
                size as u64,
                "{name}"
            );
            assert_eq!(
                sha256(&left.join(&name)),
                sha256(&right.join(&name)),
                "{name}"
            );
        }
    };
    let remote = fixture.path("remote");
    let local = fixture.path("local");
    let relayed = fixture.path("relayed");
    for dir in [&remote, &local, &relayed] {
        fs::create_dir(dir).unwrap();
    }

    let job = enqueue(
        &from,
        Direction::Upload,
        vec![source.clone()],
        remote.clone(),
    )
    .await;
    assert_eq!(collect(&job, &[]).await.0.status, Status::Completed);
    same(&remote.join("source"), &source);

    let job = enqueue(
        &from,
        Direction::Download,
        vec![remote.join("source")],
        local.clone(),
    )
    .await;
    assert_eq!(collect(&job, &[]).await.0.status, Status::Completed);
    same(&local.join("source"), &source);

    let job =
        within(to.enqueue_relay(from.clone(), vec![remote.join("source")], relayed.clone())).await;
    assert_eq!(collect(&job, &[]).await.0.status, Status::Completed);
    same(&relayed.join("source"), &source);

    // In-place overwrite of every file with different content of other sizes.
    for (seed, size) in sizes.into_iter().enumerate() {
        patterned_file(&source.join(format!("f{size}")), size, seed + 100);
    }
    let job = enqueue(
        &from,
        Direction::Upload,
        vec![source.clone()],
        remote.clone(),
    )
    .await;
    let overwrite = Answer {
        choice: Choice::Overwrite,
        apply_to_all: true,
    };
    let (summary, results) = collect(&job, &[overwrite]).await;
    assert_eq!(summary.status, Status::Completed, "{results:?}");
    same(&remote.join("source"), &source);
    disconnect(&from).await;
    disconnect(&to).await;
}

fn mode_of(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().mode() & 0o7777
}

fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

/// `root/` 0757 holding `a.txt` 0646 and `sub/` 0757 with `b.sh` 0757, plus
/// links to a file and a folder outside `root`.
fn permission_tree(fixture: &Fixture, name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let root = fixture.path(name);
    let outside = fixture.path(&format!("{name}-outside"));
    fs::create_dir_all(root.join("sub")).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::write(root.join("a.txt"), "a").unwrap();
    fs::write(root.join("sub/b.sh"), "b").unwrap();
    let target = outside.join("target.txt");
    fs::write(&target, "target").unwrap();
    symlink(&target, root.join("sub/file-link")).unwrap();
    symlink(&outside, root.join("folder-link")).unwrap();
    for (path, mode) in [
        (root.clone(), 0o757),
        (root.join("a.txt"), 0o646),
        (root.join("sub"), 0o757),
        (root.join("sub/b.sh"), 0o757),
        (target.clone(), 0o646),
        (outside.clone(), 0o757),
    ] {
        set_mode(&path, mode);
    }
    (root, target, outside)
}

async fn chmod_tree(
    session: &Session,
    paths: Vec<PathBuf>,
    change: permissions::ModeChange,
    scope: permissions::Scope,
) -> permissions::ChmodOutcome {
    within(session.chmod_tree(
        paths,
        change,
        scope,
        Arc::new(AtomicBool::new(false)),
        |_| {},
    ))
    .await
}

#[tokio::test]
async fn chmod_tree_changes_only_the_changed_bits_in_each_scope() {
    use permissions::{ModeChange, Scope};

    let fixture = Fixture::start();
    let client = client();
    let session = trust_first(&client, fixture.spec("b.pub")).await;

    // One file, every bit explicit, through the plain chmod as well.
    let single = fixture.path("single.txt");
    fs::write(&single, "x").unwrap();
    set_mode(&single, 0o644);
    within(session.chmod(single.clone(), 0o600)).await;
    assert_eq!(mode_of(&single), 0o600);
    let outcome = chmod_tree(
        &session,
        vec![single.clone()],
        ModeChange::exact(0o4750),
        Scope::Selected,
    )
    .await;
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!((outcome.items, outcome.skipped_symlinks), (1, 0));
    assert_eq!(mode_of(&single), 0o4750);
    let entry = within(session.stat(single.clone())).await;
    assert_eq!(entry.uid, Some(fs::metadata(&single).unwrap().uid()));
    assert_eq!(entry.gid, Some(fs::metadata(&single).unwrap().gid()));
    // OpenSSH's longname names the owner in listings; stat has ids only.
    let listed = within(session.list_dir(fixture.path(""))).await;
    let listed = listed
        .iter()
        .find(|entry| entry.name == "single.txt")
        .unwrap();
    assert_eq!(listed.uid, entry.uid);
    assert_eq!(listed.owner_name.as_deref(), Some(fixture.user.as_str()));
    assert!(listed.group_name.is_some());
    assert_eq!(entry.owner_name, None);

    // Clear others write and set group write everywhere: folders keep execute.
    let clear_others_write = ModeChange::new(0o022, 0o020);
    let (root, target, outside) = permission_tree(&fixture, "everything");
    let outcome = chmod_tree(
        &session,
        vec![root.clone(), root.join("sub"), root.join("folder-link")],
        clear_others_write,
        Scope::Everything,
    )
    .await;
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(outcome.items, 4);
    assert_eq!(
        outcome.skipped_symlinks, 2,
        "the selected link and the inner one"
    );
    for path in [root.clone(), root.join("sub"), root.join("sub/b.sh")] {
        assert_eq!(mode_of(&path), 0o775, "{}", path.display());
    }
    assert_eq!(mode_of(&root.join("a.txt")), 0o664);
    assert_eq!(
        mode_of(&target),
        0o646,
        "the link target outside is unchanged"
    );
    assert_eq!(mode_of(&outside), 0o757);

    // Files inside only: the selected folders keep their mode, a selected file changes.
    let clear_others_read = ModeChange::new(0o004, 0);
    let (root, target, _) = permission_tree(&fixture, "files");
    let loose = fixture.path("files-loose.txt");
    fs::write(&loose, "loose").unwrap();
    set_mode(&loose, 0o644);
    let outcome = chmod_tree(
        &session,
        vec![root.clone(), loose.clone()],
        clear_others_read,
        Scope::FilesInside,
    )
    .await;
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(outcome.skipped_symlinks, 2);
    assert_eq!(mode_of(&root), 0o757);
    assert_eq!(mode_of(&root.join("sub")), 0o757);
    assert_eq!(mode_of(&root.join("a.txt")), 0o642);
    assert_eq!(mode_of(&root.join("sub/b.sh")), 0o753);
    assert_eq!(mode_of(&loose), 0o640);
    assert_eq!(mode_of(&target), 0o646);

    // Folders inside only: the selected folder and the files keep their mode.
    let (root, target, outside) = permission_tree(&fixture, "folders");
    let outcome = chmod_tree(
        &session,
        vec![root.clone()],
        clear_others_read,
        Scope::FoldersInside,
    )
    .await;
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(mode_of(&root), 0o757);
    assert_eq!(mode_of(&root.join("sub")), 0o753);
    assert_eq!(mode_of(&root.join("a.txt")), 0o646);
    assert_eq!(mode_of(&root.join("sub/b.sh")), 0o757);
    assert_eq!(mode_of(&target), 0o646);
    assert_eq!(mode_of(&outside), 0o757);

    // Folders lose read and execute after their contents, and a locked folder
    // the change opens is changed before it is listed.
    let (root, _, _) = permission_tree(&fixture, "lock");
    let outcome = chmod_tree(
        &session,
        vec![root.clone()],
        ModeChange::exact(0o600),
        Scope::Everything,
    )
    .await;
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(mode_of(&root), 0o600);
    set_mode(&root, 0o700);
    assert_eq!(mode_of(&root.join("sub")), 0o600);
    set_mode(&root.join("sub"), 0o000);
    let outcome = chmod_tree(
        &session,
        vec![root.clone()],
        ModeChange::new(0o700, 0o700),
        Scope::Everything,
    )
    .await;
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(mode_of(&root.join("sub")), 0o700);
    assert_eq!(mode_of(&root.join("sub/b.sh")), 0o700);

    // Missing items are reported and the rest still changes.
    let missing = fixture.path("missing.txt");
    let outcome = chmod_tree(
        &session,
        vec![missing.clone(), single.clone()],
        ModeChange::exact(0o640),
        Scope::Selected,
    )
    .await;
    assert_eq!(outcome.errors.len(), 1);
    assert_eq!(outcome.errors[0].0, missing);
    assert_eq!(mode_of(&single), 0o640);
    disconnect(&session).await;
}

#[tokio::test]
async fn cancelled_chmod_tree_stops_between_items() {
    use permissions::{ModeChange, Scope};

    let fixture = Fixture::start();
    let client = client();
    let session = trust_first(&client, fixture.spec("b.pub")).await;
    let root = fixture.path("many");
    let mut files = Vec::new();
    for folder in 0..8 {
        let folder = root.join(format!("folder {folder}"));
        fs::create_dir_all(&folder).unwrap();
        for file in 0..40 {
            let file = folder.join(format!("{file}.txt"));
            fs::write(&file, "x").unwrap();
            set_mode(&file, 0o644);
            files.push(file);
        }
    }
    let cancel = Arc::new(AtomicBool::new(false));
    let signal = cancel.clone();
    let seen = Arc::new(AtomicU64::new(0));
    let progress = seen.clone();
    let outcome = within(session.chmod_tree(
        vec![root.clone()],
        ModeChange::new(0o004, 0),
        Scope::Everything,
        cancel,
        move |items| {
            progress.store(items as u64, Relaxed);
            signal.store(true, Relaxed);
        },
    ))
    .await;
    assert!(outcome.cancelled);
    assert!(outcome.items > 0 && outcome.items < files.len());
    assert_eq!(seen.load(Relaxed), outcome.items as u64);
    let changed = files.iter().filter(|file| mode_of(file) == 0o640).count();
    assert!(changed > 0 && changed < files.len(), "{changed}");
    assert_eq!(mode_of(&root) & 0o004, 0o004, "the folder changes last");
    // The session stays usable.
    assert!(within(session.list_dir(root)).await.len() == 8);
    disconnect(&session).await;
}
