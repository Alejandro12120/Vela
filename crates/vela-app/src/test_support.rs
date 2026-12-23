//! Shared test fixtures: an SFTP session served by the system `sftp-server`
//! over a socket pair, so connected screens run on the real SFTP path without
//! sshd.

use std::path::Path;

use crate::{
    components::session_switch::SessionView, files::Files, security::Security,
    workspace::Connection,
};

pub struct SftpServer {
    pub session: vela_core::Session,
    child: std::process::Child,
}

impl SftpServer {
    pub fn start() -> Option<Self> {
        use std::{os::fd::OwnedFd, process::Stdio};
        let Some(program) = [
            "/usr/lib/ssh/sftp-server",
            "/usr/lib/openssh/sftp-server",
            "/usr/libexec/sftp-server",
            "/usr/libexec/openssh/sftp-server",
        ]
        .into_iter()
        .map(Path::new)
        .find(|path| path.exists()) else {
            eprintln!("skipped: no sftp-server");
            return None;
        };
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let child = std::process::Command::new(program)
            .stdin(Stdio::from(OwnedFd::from(theirs.try_clone().unwrap())))
            .stdout(Stdio::from(OwnedFd::from(theirs)))
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .build()
            .unwrap();
        let handle = runtime.handle().clone();
        // This thread drives the socket's I/O for the session's worker.
        std::thread::spawn(move || runtime.block_on(std::future::pending::<()>()));
        ours.set_nonblocking(true).unwrap();
        let session = handle
            .block_on(async move {
                let (reader, writer) = tokio::net::UnixStream::from_std(ours)?.into_split();
                vela_core::Session::from_stream(reader, writer, None).await
            })
            .unwrap();
        Some(Self { session, child })
    }
}

/// A connection over `session` that shows `view`.
pub fn connected(session: &vela_core::Session, view: SessionView, files: Box<Files>) -> Connection {
    Connection::Connected {
        security: Security::of(session),
        session: session.clone(),
        view,
        terminals: Default::default(),
        files,
    }
}

impl Drop for SftpServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
