//! Negotiated SSH algorithms of a live connection.
//!
//! OpenSSH has no query for the algorithms a connection negotiated (`ssh -G`
//! prints the configured lists, not the result). The connection-owning `ssh`
//! (the ControlMaster on Unix, the SFTP `ssh.exe` on Windows) is started with
//! `LogVerbose` restricted to the three functions that report the choice. That
//! forces only those few log lines, whatever the configured `LogLevel`, with a
//! `file:function():line` tag, so nothing else (authentication, channels,
//! usernames) is logged. `-v` would also log every multiplexed channel and
//! print unprefixed `VERBOSE` lines such as "Authenticated to …" into the
//! error text, and it is passed on to a `ProxyJump` child, whose own key
//! exchange would then be indistinguishable from the target's.
//!
//! The stderr reader drains the pipe continuously. Debug lines are never
//! stored: they are parsed here and dropped, so error text keeps only the lines
//! OpenSSH prints without `-v`.

#[cfg(feature = "desktop")]
use std::{collections::VecDeque, io, time::Duration};

#[cfg(feature = "desktop")]
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
    sync::{OnceCell, watch},
    time::timeout,
};

/// Forces the "kex: …" lines of the client's own negotiation. OpenSSH 10
/// reports the algorithm and host key from `choose_kex` and
/// `choose_hostkeyalg`; earlier releases report everything from
/// `kex_choose_conf`. Both are included so either layout is captured.
#[cfg(feature = "desktop")]
pub(crate) const LOG_VERBOSE: &str =
    "LogVerbose=*:choose_kex():*,*:choose_hostkeyalg():*,*:kex_choose_conf():*";

/// `LogVerbose` appeared in OpenSSH 8.5. Older clients reject it as a bad
/// option, so the connection would fail; they get no option and "Unknown".
#[cfg(feature = "desktop")]
const LOG_VERBOSE_SINCE: (u32, u32) = (8, 5);

/// Bytes of non-debug stderr kept for error reports.
#[cfg(feature = "desktop")]
const STDERR_LIMIT: usize = 64 * 1024;
/// A "kex: …" line is well under this; longer debug lines are dropped unread.
#[cfg(feature = "desktop")]
const DEBUG_LINE_LIMIT: usize = 1024;
/// Algorithm names are short ASCII identifiers.
#[cfg(feature = "desktop")]
const NAME_LIMIT: usize = 128;

/// The algorithms negotiated by the connection to the target host.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KexInfo {
    /// Key exchange, for example `mlkem768x25519-sha256`.
    pub algorithm: String,
    /// Server host key signature algorithm, for example `ssh-ed25519`.
    pub host_key: Option<String>,
    /// Client to server direction.
    pub outgoing: Option<Cipher>,
    /// Server to client direction.
    pub incoming: Option<Cipher>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cipher {
    pub name: String,
    /// `None` when the cipher is an AEAD whose MAC is implicit.
    pub mac: Option<String>,
}

impl KexInfo {
    pub fn is_post_quantum(&self) -> bool {
        is_post_quantum(&self.algorithm)
    }

    #[cfg(feature = "desktop")]
    fn complete(&self) -> bool {
        self.host_key.is_some() && self.outgoing.is_some() && self.incoming.is_some()
    }
}

/// Hybrid ML-KEM (`mlkem768x25519-sha256`, `mlkem768nistp256-sha256`,
/// `mlkem1024nistp384-sha384`) and Streamlined NTRU Prime
/// (`sntrup761x25519-sha512`, also with `@openssh.com`) key exchanges.
pub fn is_post_quantum(algorithm: &str) -> bool {
    let algorithm = algorithm.to_ascii_lowercase();
    algorithm.starts_with("mlkem") || algorithm.starts_with("sntrup")
}

/// Whether the system `ssh` accepts [`LOG_VERBOSE`]. Probed once per process
/// with `ssh -V`; an unreadable version counts as unsupported.
#[cfg(feature = "desktop")]
pub(crate) async fn log_verbose_supported() -> bool {
    static SUPPORTED: OnceCell<bool> = OnceCell::const_new();
    *SUPPORTED
        .get_or_init(|| async {
            let mut command = Command::new(crate::ssh::ssh_program());
            command
                .arg("-V")
                .stdin(std::process::Stdio::null())
                .env("LC_ALL", "C")
                .kill_on_drop(true);
            #[cfg(windows)]
            command.creation_flags(crate::platform::CREATE_NO_WINDOW);
            let Ok(Ok(output)) = timeout(Duration::from_secs(5), command.output()).await else {
                return false;
            };
            let text = String::from_utf8_lossy(&output.stderr);
            let version = openssh_version(&text)
                .or_else(|| openssh_version(&String::from_utf8_lossy(&output.stdout)));
            version.is_some_and(|version| version >= LOG_VERBOSE_SINCE)
        })
        .await
}

/// Reads `OpenSSH_10.6p2, …`, `OpenSSH_9.2p1 Debian-2+deb12u3, …` or
/// `OpenSSH_for_Windows_9.5p1, …`.
#[cfg(feature = "desktop")]
fn openssh_version(text: &str) -> Option<(u32, u32)> {
    let rest = text.split_once("OpenSSH_")?.1;
    let rest = rest.strip_prefix("for_Windows_").unwrap_or(rest);
    let mut parts = rest.split(|c: char| !c.is_ascii_digit());
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    Some((major, minor))
}

/// Reads a child's stderr to EOF. Non-debug output is returned, capped to its
/// last [`STDERR_LIMIT`] bytes. Debug lines are parsed for the key exchange of
/// process `pid` and discarded.
#[cfg(feature = "desktop")]
pub(crate) async fn read_stderr<R: AsyncRead + Unpin>(
    mut reader: R,
    pid: Option<u32>,
    kex: watch::Sender<Option<KexInfo>>,
) -> io::Result<Vec<u8>> {
    let mut sink = StderrSink::new(pid);
    let mut buffer = [0; 4096];
    loop {
        let count = reader.read(&mut buffer).await?;
        if count == 0 {
            return Ok(sink.finish());
        }
        if sink.push(&buffer[..count]) {
            kex.send_replace(sink.parser.current.clone());
        }
    }
}

/// Waits up to `wait` for a complete report and returns what was captured.
#[cfg(feature = "desktop")]
pub(crate) async fn negotiated(
    receiver: &mut watch::Receiver<Option<KexInfo>>,
    wait: Duration,
) -> Option<KexInfo> {
    let _ = timeout(
        wait,
        receiver.wait_for(|kex| kex.as_ref().is_some_and(KexInfo::complete)),
    )
    .await;
    receiver.borrow().clone()
}

#[cfg(feature = "desktop")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum Line {
    /// Fewer than the bytes of a level prefix seen.
    Undecided,
    /// An ordinary line, copied straight to the kept output.
    Keep,
    /// A debug line, collected for parsing and then dropped.
    Debug { overflow: bool },
    /// A line starting with `** `, collected to recognise the post-quantum
    /// warning.
    Notice,
}

#[cfg(feature = "desktop")]
struct StderrSink {
    kept: VecDeque<u8>,
    line: Vec<u8>,
    state: Line,
    /// Inside the `** ` block of OpenSSH's post-quantum warning.
    pq_warning: bool,
    parser: KexParser,
}

/// `debug1:`, `debug2:` or `debug3:`.
#[cfg(feature = "desktop")]
const DEBUG_PREFIX: usize = 7;

/// OpenSSH 10.1 and later print this block (`WarnWeakCrypto`, on by default)
/// when the server offers no post-quantum key exchange. It is not an error: it
/// is dropped so it never reads as a failure's cause, and the header indicator
/// reports the same fact.
#[cfg(feature = "desktop")]
const PQ_WARNING: &[u8] = b"** WARNING: connection is not using a post-quantum key exchange";

#[cfg(feature = "desktop")]
impl StderrSink {
    fn new(pid: Option<u32>) -> Self {
        Self {
            kept: VecDeque::new(),
            line: Vec::new(),
            state: Line::Undecided,
            pq_warning: false,
            parser: KexParser::new(pid),
        }
    }

    /// Returns whether the parsed key exchange changed.
    fn push(&mut self, bytes: &[u8]) -> bool {
        let mut changed = false;
        for &byte in bytes {
            match self.state {
                Line::Keep => {
                    self.keep(&[byte]);
                    if byte == b'\n' {
                        self.state = Line::Undecided;
                    }
                }
                Line::Undecided | Line::Notice if byte == b'\n' => {
                    let mut line = std::mem::take(&mut self.line);
                    line.push(b'\n');
                    self.end_line(line);
                    self.state = Line::Undecided;
                }
                Line::Undecided => {
                    self.line.push(byte);
                    if self.line.len() == DEBUG_PREFIX {
                        if is_debug_prefix(&self.line) {
                            self.state = Line::Debug { overflow: false };
                        } else if self.line.starts_with(b"** ") {
                            self.state = Line::Notice;
                        } else {
                            self.pq_warning = false;
                            let line = std::mem::take(&mut self.line);
                            self.keep(&line);
                            self.state = Line::Keep;
                        }
                    }
                }
                Line::Notice => {
                    self.line.push(byte);
                    if self.line.len() >= DEBUG_LINE_LIMIT {
                        self.pq_warning = false;
                        let line = std::mem::take(&mut self.line);
                        self.keep(&line);
                        self.state = Line::Keep;
                    }
                }
                Line::Debug { overflow } if byte == b'\n' => {
                    if !overflow {
                        changed |= self.parser.line(&self.line);
                    }
                    self.line.clear();
                    self.state = Line::Undecided;
                }
                Line::Debug { .. } => {
                    if self.line.len() < DEBUG_LINE_LIMIT {
                        self.line.push(byte);
                    } else {
                        self.state = Line::Debug { overflow: true };
                    }
                }
            }
        }
        changed
    }

    /// Keeps a complete short or `** ` line unless it belongs to the
    /// post-quantum warning.
    fn end_line(&mut self, line: Vec<u8>) {
        if line.starts_with(PQ_WARNING) {
            self.pq_warning = true;
        } else if !(self.pq_warning && line.starts_with(b"** ")) {
            self.pq_warning = false;
            self.keep(&line);
        }
    }

    fn keep(&mut self, bytes: &[u8]) {
        let overflow = (self.kept.len() + bytes.len()).saturating_sub(STDERR_LIMIT);
        self.kept.drain(..overflow.min(self.kept.len()));
        let skip = bytes.len().saturating_sub(STDERR_LIMIT);
        self.kept.extend(&bytes[skip..]);
    }

    fn finish(mut self) -> Vec<u8> {
        // A trailing debug fragment is dropped like a complete debug line.
        if matches!(self.state, Line::Undecided | Line::Notice) && !self.line.is_empty() {
            let line = std::mem::take(&mut self.line);
            self.end_line(line);
        }
        Vec::from(self.kept)
    }
}

#[cfg(feature = "desktop")]
fn is_debug_prefix(prefix: &[u8]) -> bool {
    matches!(prefix, [b'd', b'e', b'b', b'u', b'g', b'1'..=b'3', b':'])
}

/// The functions [`LOG_VERBOSE`] forces. OpenSSH puts their tag before the
/// message only when the line was forced, so untagged lines, such as those of
/// a `ProxyJump` child logging at `DEBUG`, never count.
#[cfg(feature = "desktop")]
const TAGS: [&str; 3] = [
    ":choose_kex():",
    ":choose_hostkeyalg():",
    ":kex_choose_conf():",
];

#[cfg(feature = "desktop")]
struct KexParser {
    pid: Option<u32>,
    current: Option<KexInfo>,
}

#[cfg(feature = "desktop")]
impl KexParser {
    fn new(pid: Option<u32>) -> Self {
        Self { pid, current: None }
    }

    /// Parses one debug line. Returns whether the record changed.
    fn line(&mut self, line: &[u8]) -> bool {
        let Ok(line) = std::str::from_utf8(line) else {
            return false;
        };
        let line = line.trim_end_matches(['\r', '\n']);
        let Some(tag_end) = TAGS
            .iter()
            .find_map(|tag| line.find(tag).map(|start| start + tag.len()))
        else {
            return false;
        };
        // The rest of the tag is the line number and, since OpenSSH 9.8,
        // "(bin=ssh, pid=N)". A line from another process, such as a ProxyJump
        // client that inherited LogVerbose from the user's configuration, is
        // not this connection.
        let Some((tag, message)) = line[tag_end..].split_once(": kex: ") else {
            return false;
        };
        if let Some((_, rest)) = tag.split_once("pid=") {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            if let (Some(expected), Ok(found)) = (self.pid, digits.parse::<u32>())
                && expected != found
            {
                return false;
            }
        }
        if let Some(name) = message.strip_prefix("algorithm: ") {
            // A new negotiation (the first one or a re-key) starts over.
            let Some(name) = algorithm_name(name) else {
                self.current = None;
                return true;
            };
            self.current = Some(KexInfo {
                algorithm: name,
                ..KexInfo::default()
            });
            return true;
        }
        let Some(current) = &mut self.current else {
            return false;
        };
        if let Some(name) = message.strip_prefix("host key algorithm: ") {
            current.host_key = algorithm_name(name);
            return true;
        }
        let (outgoing, rest) = if let Some(rest) = message.strip_prefix("client->server ") {
            (true, rest)
        } else if let Some(rest) = message.strip_prefix("server->client ") {
            (false, rest)
        } else {
            return false;
        };
        let (name, mac) = if let Some(rest) = rest.strip_prefix("cipher: ") {
            // "cipher: <c> MAC: <m> compression: <z>" (OpenSSH 7.3 and later).
            let Some((name, rest)) = rest.split_once(" MAC: ") else {
                return false;
            };
            (name, rest.split_once(' ').map_or(rest, |(mac, _)| mac))
        } else {
            // "<c> <m> <z>" (earlier releases).
            let mut fields = rest.split_ascii_whitespace();
            let (Some(name), Some(mac)) = (fields.next(), fields.next()) else {
                return false;
            };
            (name, mac)
        };
        let Some(name) = algorithm_name(name) else {
            return false;
        };
        let cipher = Some(Cipher {
            name,
            mac: (mac != "<implicit>").then(|| algorithm_name(mac)).flatten(),
        });
        if outgoing {
            current.outgoing = cipher;
        } else {
            current.incoming = cipher;
        }
        true
    }
}

/// Accepts one algorithm identifier. "(no match)" and anything that is not a
/// plain name are rejected rather than guessed.
#[cfg(feature = "desktop")]
fn algorithm_name(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()
        && text.len() <= NAME_LIMIT
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"@._+-".contains(&byte)))
    .then(|| text.to_owned())
}

#[cfg(all(test, feature = "desktop"))]
mod tests {
    use super::*;

    /// `ssh` 10.6 with the forced tags, as captured from a loopback sshd.
    const OPENSSH_10: &str = "\
debug2: kex.c:kex_choose_conf():979 (bin=ssh, pid=4242): local client KEXINIT proposal\r
debug2: kex.c:kex_choose_conf():982 (bin=ssh, pid=4242): peer server KEXINIT proposal\r
debug3: kex.c:kex_choose_conf():1006 (bin=ssh, pid=4242): will use strict KEX ordering\r
debug1: kex.c:choose_kex():906 (bin=ssh, pid=4242): kex: algorithm: mlkem768x25519-sha256\r
debug1: kex.c:choose_hostkeyalg():925 (bin=ssh, pid=4242): kex: host key algorithm: ssh-ed25519\r
debug1: kex.c:kex_choose_conf():1069 (bin=ssh, pid=4242): kex: server->client cipher: chacha20-poly1305@openssh.com MAC: <implicit> compression: none\r
debug1: kex.c:kex_choose_conf():1069 (bin=ssh, pid=4242): kex: client->server cipher: chacha20-poly1305@openssh.com MAC: <implicit> compression: none\r
";

    /// Older layout: no pid in the tag, everything from `kex_choose_conf`.
    const OPENSSH_8: &str = "\
debug1: kex.c:kex_choose_conf():1118: kex: algorithm: curve25519-sha256\n\
debug1: kex.c:kex_choose_conf():1123: kex: host key algorithm: ecdsa-sha2-nistp256\n\
debug1: kex.c:kex_choose_conf():1164: kex: server->client cipher: aes128-ctr MAC: hmac-sha2-256-etm@openssh.com compression: none\n\
debug1: kex.c:kex_choose_conf():1164: kex: client->server cipher: aes128-ctr MAC: hmac-sha2-256-etm@openssh.com compression: none\n\
";

    fn parse(text: &str, pid: Option<u32>) -> (Option<KexInfo>, String) {
        let mut sink = StderrSink::new(pid);
        sink.push(text.as_bytes());
        let kex = sink.parser.current.clone();
        (kex, String::from_utf8(sink.finish()).unwrap())
    }

    fn cipher(name: &str, mac: Option<&str>) -> Option<Cipher> {
        Some(Cipher {
            name: name.into(),
            mac: mac.map(Into::into),
        })
    }

    #[test]
    fn every_report_layout_is_parsed_and_dropped() {
        /// OpenSSH before 7.5 did not label the ciphers.
        const UNLABELLED: &str = "\
debug1: kex.c:kex_choose_conf():800: kex: algorithm: diffie-hellman-group14-sha256\n\
debug1: kex.c:kex_choose_conf():801: kex: host key algorithm: ssh-rsa\n\
debug1: kex.c:kex_choose_conf():820: kex: server->client aes128-ctr hmac-sha1 none\n\
debug1: kex.c:kex_choose_conf():820: kex: client->server aes256-gcm@openssh.com <implicit> none\n";

        let chacha = cipher("chacha20-poly1305@openssh.com", None);
        let aes = cipher("aes128-ctr", Some("hmac-sha2-256-etm@openssh.com"));
        let openssh_10 = |algorithm: &str| KexInfo {
            algorithm: algorithm.into(),
            host_key: Some("ssh-ed25519".into()),
            outgoing: chacha.clone(),
            incoming: chacha.clone(),
        };
        let openssh_8 = |algorithm: &str| KexInfo {
            algorithm: algorithm.into(),
            host_key: Some("ecdsa-sha2-nistp256".into()),
            outgoing: aes.clone(),
            incoming: aes.clone(),
        };
        for (label, text, pid, expected, post_quantum) in [
            (
                "OpenSSH 10",
                OPENSSH_10.to_owned(),
                Some(4242),
                openssh_10("mlkem768x25519-sha256"),
                true,
            ),
            (
                "no pid in the tag",
                OPENSSH_8.to_owned(),
                None,
                openssh_8("curve25519-sha256"),
                false,
            ),
            (
                "CRLF from Win32-OpenSSH",
                OPENSSH_8.replace('\n', "\r\n"),
                None,
                openssh_8("curve25519-sha256"),
                false,
            ),
            (
                "unlabelled ciphers",
                UNLABELLED.to_owned(),
                None,
                KexInfo {
                    algorithm: "diffie-hellman-group14-sha256".into(),
                    host_key: Some("ssh-rsa".into()),
                    outgoing: cipher("aes256-gcm@openssh.com", None),
                    incoming: cipher("aes128-ctr", Some("hmac-sha1")),
                },
                false,
            ),
            (
                "a new exchange replaces the first",
                format!(
                    "{OPENSSH_10}{}",
                    OPENSSH_10.replace("mlkem768x25519-sha256", "sntrup761x25519-sha512")
                ),
                Some(4242),
                openssh_10("sntrup761x25519-sha512"),
                true,
            ),
            (
                // A jump client that inherited LogVerbose from the user's
                // configuration on a release without pid tags negotiates first.
                "the target wins over a jump host without a pid",
                format!(
                    "{OPENSSH_8}{}",
                    OPENSSH_8.replace("curve25519-sha256", "sntrup761x25519-sha512@openssh.com")
                ),
                Some(99),
                openssh_8("sntrup761x25519-sha512@openssh.com"),
                true,
            ),
        ] {
            let text = format!("Bad things\n{text}ssh: Could not resolve hostname x\r\n");
            // Whole, and split across reads.
            for size in [text.len(), 3] {
                let mut sink = StderrSink::new(pid);
                for chunk in text.as_bytes().chunks(size) {
                    sink.push(chunk);
                }
                let kex = sink.parser.current.clone().expect(label);
                assert_eq!(kex, expected, "{label}, reads of {size}");
                assert_eq!(kex.is_post_quantum(), post_quantum, "{label}");
                assert!(kex.complete(), "{label}");
                assert_eq!(
                    String::from_utf8(sink.finish()).unwrap(),
                    "Bad things\nssh: Could not resolve hostname x\r\n",
                    "{label}, reads of {size}"
                );
            }
        }
    }

    #[test]
    fn error_lines_are_kept_byte_for_byte_around_debug_lines() {
        let error = "ssh: connect to host 127.0.0.1 port 1: Connection refused\r\n";
        let warning = "Warning: Permanently added '[127.0.0.1]:2222' (ED25519) to the list of known hosts.\r\n";
        let text = format!("{warning}{OPENSSH_10}{error}debug1: trailing fragment");
        let (kex, kept) = parse(&text, Some(4242));
        assert!(kex.is_some());
        assert_eq!(kept, format!("{warning}{error}"));
        // A short or unterminated non-debug line survives too.
        let (_, kept) = parse("x\nPermission denied", None);
        assert_eq!(kept, "x\nPermission denied");
    }

    #[test]
    fn untagged_and_foreign_lines_are_ignored() {
        // `-v` output, or a ProxyJump client logging at DEBUG, has no tag.
        let jump = "debug1: kex: algorithm: curve25519-sha256\n";
        assert_eq!(parse(jump, Some(1)).0, None);
        // A forced line of another process.
        let other = OPENSSH_10.replace("pid=4242", "pid=7");
        assert_eq!(parse(&other, Some(4242)).0, None);
        // Jump first, then the target: only the target counts.
        let both = format!("{jump}{OPENSSH_10}");
        assert_eq!(
            parse(&both, Some(4242)).0.unwrap().algorithm,
            "mlkem768x25519-sha256"
        );
    }

    #[test]
    fn unmatched_or_malformed_names_are_not_guessed() {
        let line = "debug1: kex.c:choose_kex():906 (bin=ssh, pid=1): kex: algorithm: (no match)\n";
        assert_eq!(parse(line, Some(1)).0, None);
        let line = "debug1: kex.c:choose_kex():906 (bin=ssh, pid=1): kex: algorithm: a b\n";
        assert_eq!(parse(line, Some(1)).0, None);
        // Host key and ciphers without a preceding algorithm line are ignored.
        let line = "debug1: kex.c:choose_hostkeyalg():925 (bin=ssh, pid=1): kex: host key algorithm: ssh-ed25519\n";
        assert_eq!(parse(line, Some(1)).0, None);
    }

    #[test]
    fn long_debug_lines_are_dropped_and_memory_stays_bounded() {
        let mut sink = StderrSink::new(None);
        let long = format!("debug1: {}\n", "x".repeat(10 * DEBUG_LINE_LIMIT));
        for _ in 0..100 {
            sink.push(long.as_bytes());
        }
        assert!(sink.line.capacity() <= 2 * DEBUG_LINE_LIMIT);
        let noise = "e".repeat(1000) + "\n";
        for _ in 0..200 {
            sink.push(noise.as_bytes());
        }
        let kept = sink.finish();
        assert_eq!(kept.len(), STDERR_LIMIT);
        assert!(kept.ends_with(b"e\n"));
    }

    /// OpenSSH 10.1+ `WarnWeakCrypto` block, exactly as written to stderr.
    const PQ_WARNING_BLOCK: &str = "\
** WARNING: connection is not using a post-quantum key exchange algorithm.\r\n\
** This session may be vulnerable to \"store now, decrypt later\" attacks.\r\n\
** The server may need to be upgraded. See https://openssh.com/pq.html\r\n";

    #[test]
    fn post_quantum_warning_is_not_kept_as_error_text() {
        let denied = "user@127.0.0.1: Permission denied (publickey).\r\n";
        let text = format!("{OPENSSH_8}{PQ_WARNING_BLOCK}{denied}");
        let (kex, kept) = parse(&text, None);
        assert_eq!(kex.unwrap().algorithm, "curve25519-sha256");
        assert_eq!(kept, denied);
        // Other `** ` lines, and the warning split across reads, are handled.
        let other = "** Something else\n";
        let mut sink = StderrSink::new(None);
        for chunk in format!("{PQ_WARNING_BLOCK}{other}").as_bytes().chunks(5) {
            sink.push(chunk);
        }
        assert_eq!(String::from_utf8(sink.finish()).unwrap(), "");
        let (_, kept) = parse(&format!("x\n{other}"), None);
        assert_eq!(kept, format!("x\n{other}"));
    }

    #[cfg(unix)]
    #[test]
    fn post_quantum_warning_does_not_change_error_classification() {
        use std::os::unix::process::ExitStatusExt;
        let status = std::process::ExitStatus::from_raw(255 << 8);
        let (_, kept) = parse(
            &format!("{PQ_WARNING_BLOCK}ssh: connect to host h port 22: Connection refused\r\n"),
            None,
        );
        let error = crate::Error::ssh(status, kept.clone());
        assert!(
            matches!(error, crate::Error::ConnectFailed { .. }),
            "{error}"
        );
        assert!(!error.to_string().contains("post-quantum"));
        let (_, kept) = parse(
            &format!("{PQ_WARNING_BLOCK}u@h: Permission denied (publickey).\r\n"),
            None,
        );
        assert!(matches!(
            crate::Error::ssh(status, kept),
            crate::Error::AuthFailed { .. }
        ));
    }

    #[test]
    fn post_quantum_classification() {
        for name in [
            "mlkem768x25519-sha256",
            "mlkem768nistp256-sha256",
            "mlkem1024nistp384-sha384",
            "sntrup761x25519-sha512",
            "sntrup761x25519-sha512@openssh.com",
        ] {
            assert!(is_post_quantum(name), "{name}");
        }
        for name in [
            "curve25519-sha256",
            "curve25519-sha256@libssh.org",
            "ecdh-sha2-nistp256",
            "diffie-hellman-group14-sha256",
            "diffie-hellman-group-exchange-sha256",
            "",
        ] {
            assert!(!is_post_quantum(name), "{name}");
        }
    }

    #[test]
    fn openssh_versions() {
        assert_eq!(
            openssh_version("OpenSSH_10.6p2, OpenSSL 4.1.0 23 Oct 2026\n"),
            Some((10, 6))
        );
        assert_eq!(
            openssh_version("OpenSSH_9.2p1 Debian-2+deb12u3, OpenSSL 3.0.15"),
            Some((9, 2))
        );
        assert_eq!(
            openssh_version("OpenSSH_for_Windows_9.5p1, LibreSSL 3.8.2"),
            Some((9, 5))
        );
        assert_eq!(
            openssh_version("OpenSSH_8.1p1, LibreSSL 3.0.2"),
            Some((8, 1))
        );
        assert!(openssh_version("OpenSSH_8.1p1").unwrap() < LOG_VERBOSE_SINCE);
        assert!(openssh_version("OpenSSH_8.5p1").unwrap() >= LOG_VERBOSE_SINCE);
        assert_eq!(openssh_version("Sun_SSH_1.1"), None);
    }

    #[tokio::test]
    async fn reader_publishes_and_returns_kept_output() {
        let text = format!("{OPENSSH_10}fatal error\n");
        let (send, mut receive) = watch::channel(None);
        let kept = read_stderr(text.as_bytes(), Some(4242), send)
            .await
            .unwrap();
        assert_eq!(kept, b"fatal error\n");
        let kex = negotiated(&mut receive, Duration::ZERO).await.unwrap();
        assert_eq!(kex.algorithm, "mlkem768x25519-sha256");
    }
}
