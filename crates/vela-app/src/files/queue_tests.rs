//! Transfers across connections, on a real SFTP session: what Retry repeats,
//! what it refuses and who is asked about conflicts.

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

use rune::{Key, Mods, Runtime};
use vela_core::transfer::{Direction, Spec, Status};

use super::Row;
use crate::{
    App,
    components::session_switch::SessionView,
    dock,
    files::transfers::TransferOrigin,
    test_support::{SftpServer, connected},
    tests::{frames, press, runtime, server, settle},
};

struct Fixture {
    rt: Runtime<App>,
    dir: tempfile::TempDir,
    _sftp: Vec<SftpServer>,
}

impl Fixture {
    /// Servers "a" (Alpha), connected and selected, and "b" (Bravo), not
    /// connected, with a folder for each side.
    fn new() -> Option<Self> {
        let dir = tempfile::tempdir().unwrap();
        for name in ["config", "local", "remote"] {
            fs::create_dir(dir.path().join(name)).unwrap();
        }
        let servers = vec![server("a", "Alpha", false), server("b", "Bravo", false)];
        let rt = runtime(&dir.path().join("config"), servers);
        let mut fixture = Self {
            rt,
            dir,
            _sftp: Vec::new(),
        };
        fixture.connect("a").then_some(fixture)
    }

    fn connect(&mut self, id: &'static str) -> bool {
        let Some(sftp) = SftpServer::start() else {
            return false;
        };
        let session = sftp.session.clone();
        let remote = self.remote("");
        self.rt.update(move |s, _| {
            let files = s.ws.new_files(id, id, session.clone(), remote);
            let connection = connected(&session, SessionView::Files, files);
            s.ws.connections.insert(id.into(), connection);
        });
        self._sftp.push(sftp);
        frames(&mut self.rt, 2);
        true
    }

    /// The connection ends as it does when the server goes away.
    fn disconnect(&mut self, id: &'static str) {
        let session = self.rt.state.ws.session(id).unwrap().clone();
        crate::worker::block_on(session.disconnect()).unwrap();
        self.rt.update(move |s, _| {
            s.ws.files_disconnected(id, &session);
            s.ws.connections.remove(id);
        });
        frames(&mut self.rt, 2);
    }

    fn local(&self, name: &str) -> PathBuf {
        self.dir.path().join("local").join(name)
    }

    fn remote(&self, name: &str) -> PathBuf {
        self.dir.path().join("remote").join(name)
    }

    fn upload(&mut self, names: &[&str]) {
        let sources = names.iter().map(|name| self.local(name)).collect();
        let destination = self.remote("");
        self.rt.update(move |s, _| {
            let session = s.ws.session("a").unwrap().clone();
            let pane = s.ws.files_mut("a").unwrap().remote.as_ref().unwrap().id;
            let spec = Spec {
                direction: Direction::Upload,
                sources,
                destination,
            };
            s.ws.start_transfer("a", TransferOrigin::Session(session), spec, pane);
        });
    }

    fn row(&self) -> &Row {
        let [row] = self.rt.state.ws.queue.rows.as_slice() else {
            panic!("{} rows", self.rt.state.ws.queue.rows.len());
        };
        row
    }

    fn finished(&mut self) -> Status {
        settle(&mut self.rt, |app| {
            app.ws.queue.rows.iter().all(Row::finished)
        });
        frames(&mut self.rt, 2);
        self.row().status
    }

    fn asked(&mut self) {
        settle(&mut self.rt, |app| !app.ws.queue.questions.is_empty());
        frames(&mut self.rt, 2);
    }

    fn shows(&self, key: &str) -> bool {
        self.rt.find(key).is_some()
    }
}

fn text_of(path: impl AsRef<Path>) -> String {
    fs::read_to_string(path).unwrap()
}

/// The first file was copied and then changed on the server: a retry of the
/// batch leaves it alone, without even asking.
#[test]
fn a_retry_repeats_only_what_failed() {
    let Some(mut f) = Fixture::new() else { return };
    fs::write(f.local("done.txt"), "one").unwrap();
    fs::write(f.local("locked.txt"), "two").unwrap();
    let lock = |mode| {
        fs::set_permissions(
            f.dir.path().join("local/locked.txt"),
            PermissionsExt::from_mode(mode),
        )
        .unwrap()
    };
    lock(0o000);
    if fs::read(f.local("locked.txt")).is_ok() {
        return; // root reads anything
    }
    f.upload(&["done.txt", "locked.txt"]);
    assert_eq!(f.finished(), Status::CompletedWithErrors);
    let reason = f.row().reason().unwrap();
    assert!(reason.path.ends_with("locked.txt"));
    assert!(reason.reason.starts_with(char::is_uppercase));
    assert_eq!(crate::activity::attention(&f.rt.state.ws), (1, true));
    fs::write(f.remote("done.txt"), "edited since").unwrap();

    fs::set_permissions(f.local("locked.txt"), PermissionsExt::from_mode(0o600)).unwrap();
    f.rt.click("dock-retry");
    assert_eq!(f.finished(), Status::Completed);
    assert_eq!(text_of(f.remote("done.txt")), "edited since");
    assert_eq!(text_of(f.remote("locked.txt")), "two");
    assert_eq!(f.row().name(), "locked.txt");
    assert_eq!(crate::activity::attention(&f.rt.state.ws), (0, false));
}

/// The connection ends while a question is open. The row stays, says why and
/// offers nothing until the server is back; then it asks again.
#[test]
fn a_transfer_survives_its_connection_and_asks_again() {
    let Some(mut f) = Fixture::new() else { return };
    fs::write(f.local("notes.txt"), "new").unwrap();
    fs::write(f.remote("notes.txt"), "original").unwrap();
    f.upload(&["notes.txt"]);
    f.asked();
    assert!(f.shows("transfer-conflict"));
    f.disconnect("a");
    assert_eq!(f.finished(), Status::Error);
    assert_eq!(f.row().reason().unwrap().reason, "Alpha disconnected");
    assert!(!f.shows("transfer-conflict"));
    assert!(!f.shows("dock-retry"), "nothing to retry on");
    assert_eq!(
        crate::activity::server_activity(&f.rt.state.ws, "a").failed,
        1
    );
    let key = f.row().key;
    f.rt.update(move |s, _| s.ws.retry_transfer(key));
    assert!(f.row().failed(), "refused without the server");

    assert!(f.connect("a"));
    f.rt.click("dock-retry");
    f.asked();
    assert_eq!(text_of(f.remote("notes.txt")), "original");
    f.rt.click("Overwrite");
    assert_eq!(f.finished(), Status::Completed);
    assert_eq!(text_of(f.remote("notes.txt")), "new");
}

/// "Disconnect" doesn't wait for a running transfer. It fails, and what it had
/// sent doesn't pass for the whole file.
#[test]
fn disconnect_ends_a_running_transfer_that_can_be_retried() {
    let Some(mut f) = Fixture::new() else { return };
    let file = fs::File::create(f.local("large.bin")).unwrap();
    file.set_len(16 << 30).unwrap(); // Sparse, and never sent whole.
    f.upload(&["large.bin"]);
    settle(&mut f.rt, |app| {
        app.ws.queue.rows.iter().any(|row| row.bytes > 0)
    });
    f.rt.update(|s, _| s.ws.disconnect("a"));
    assert_eq!(f.finished(), Status::Error);
    assert_eq!(f.row().reason().unwrap().reason, "Alpha disconnected");
    assert!(!f.remote("large.bin").exists());

    settle(&mut f.rt, |app| !app.ws.connections.contains_key("a"));
    file.set_len(4).unwrap();
    assert!(f.connect("a"));
    f.rt.click("dock-retry");
    assert_eq!(f.finished(), Status::Completed);
    assert_eq!(fs::metadata(f.remote("large.bin")).unwrap().len(), 4);
}

/// The same entry of the server list can be edited to be another machine.
#[test]
fn a_retry_never_goes_to_another_host() {
    let Some(mut f) = Fixture::new() else { return };
    fs::write(f.local("notes.txt"), "new").unwrap();
    fs::write(f.remote("notes.txt"), "original").unwrap();
    f.upload(&["notes.txt"]);
    f.asked();
    f.disconnect("a");
    f.finished();
    f.rt.state.ws.servers[0].host = "elsewhere.example".into();
    assert!(f.connect("a"));
    assert_eq!(
        f.rt.state.ws.retry_state(f.row()),
        super::Retry::Blocked("Alpha now points to another account or host".into())
    );
    assert!(!f.shows("dock-retry"));
}

/// Another server's page doesn't open the question by itself. It can be
/// answered from there.
#[test]
fn a_question_of_another_server_waits_in_the_dock() {
    let Some(mut f) = Fixture::new() else { return };
    fs::write(f.local("notes.txt"), "new").unwrap();
    fs::write(f.remote("notes.txt"), "original").unwrap();
    f.rt.update(|s, _| s.ws.select("b"));
    f.upload(&["notes.txt"]);
    f.asked();
    assert!(!f.shows("transfer-conflict"));
    assert_eq!(crate::activity::attention(&f.rt.state.ws).0, 1);
    f.rt.click("dock-answer");
    frames(&mut f.rt, 2);
    assert!(f.shows("transfer-conflict"));
    f.rt.click("Skip");
    assert_eq!(f.finished(), Status::Completed);
    assert_eq!(text_of(f.remote("notes.txt")), "original");
}

#[test]
fn a_canceled_transfer_can_be_retried_or_dismissed_in_activity() {
    let Some(mut f) = Fixture::new() else { return };
    fs::write(f.local("notes.txt"), "new").unwrap();
    fs::write(f.remote("notes.txt"), "original").unwrap();
    f.upload(&["notes.txt"]);
    f.asked();
    f.rt.click("cancel-transfer");
    assert_eq!(f.finished(), Status::Cancelled);
    assert_eq!(crate::activity::attention(&f.rt.state.ws), (0, false));
    let key = f.row().key;
    f.rt.click(dock::TOGGLE);
    frames(&mut f.rt, 2);
    f.rt.click(&format!("transfer-retry/{key}"));
    f.asked();
    f.rt.click("Rename");
    assert_eq!(f.finished(), Status::Completed);
    assert_eq!(text_of(f.remote("notes (1).txt")), "new");
    f.rt.click(&format!("transfer-dismiss/{key}"));
    frames(&mut f.rt, 2);
    assert!(f.rt.state.ws.queue.rows.is_empty());
    assert!(f.shows("activity-none"));
    f.rt.update(|_, tx| tx.focus(dock::PANEL, false));
    press(&mut f.rt, Key::Escape, Mods::NONE);
}

/// A copy between two servers needs both again.
#[test]
fn a_relay_waits_for_both_servers() {
    let Some(mut f) = Fixture::new() else { return };
    assert!(f.connect("b"));
    fs::create_dir(f.remote("out")).unwrap();
    fs::write(f.remote("notes.txt"), "new").unwrap();
    fs::write(f.remote("out/notes.txt"), "original").unwrap();
    let (source, destination) = (f.remote("notes.txt"), f.remote("out"));
    f.rt.update(move |s, _| {
        let session = |id| s.ws.session(id).unwrap().clone();
        let origin = TransferOrigin::Relay {
            source: session("b"),
            destination: session("a"),
        };
        let spec = Spec {
            direction: Direction::Relay,
            sources: vec![source],
            destination,
        };
        let pane = s.ws.files_mut("a").unwrap().remote.as_ref().unwrap().id;
        s.ws.start_transfer("a", origin, spec, pane);
    });
    assert_eq!((f.row().from.name(), f.row().to.name()), ("Bravo", "Alpha"));
    f.asked();
    f.disconnect("b");
    assert_eq!(f.finished(), Status::Error);
    assert_eq!(
        f.row().reason().unwrap().reason,
        "The source server disconnected"
    );
    assert_eq!(
        f.rt.state.ws.retry_state(f.row()),
        super::Retry::Blocked("Bravo isn't connected".into())
    );
    assert!(f.connect("b"));
    f.rt.click("dock-retry");
    f.asked();
    f.rt.click("Overwrite");
    assert_eq!(f.finished(), Status::Completed);
    assert_eq!(text_of(f.remote("out/notes.txt")), "new");
}

#[test]
fn a_reason_of_two_lines_reads_as_one() {
    assert_eq!(
        super::one_line("SFTP failed\nNo space\u{202e} left"),
        r"SFTP failed: No space\u{202e} left"
    );
}
