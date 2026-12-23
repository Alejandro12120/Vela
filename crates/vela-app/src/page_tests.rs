//! The page of the selected server while it changes: whatever the server's
//! state before and after, nothing of the old page is drawn once the new one
//! is.

use std::time::Instant;

use rune::{ElementInfo, Key, Mods, Runtime};
use vela_core::{ConnectCancel, Error, askpass, edit};

use crate::{
    App,
    components::session_switch::SessionView,
    dialogs,
    files::edits::EditDialog,
    form,
    mcp::tests::private_dir,
    sidebar::select_key,
    test_support::{SftpServer, connected},
    tests::{frames, press, runtime_sized, server},
    workspace::{Connection, Dialog, Event},
};

/// What the selected server may show, and no server at all.
const STATES: [&str; 9] = [
    "none",
    "idle",
    "connecting",
    "cancellable",
    "disconnecting",
    "failed",
    "refused",
    "files",
    "terminal",
];

struct Pages {
    rt: Runtime<App>,
    sftp: SftpServer,
    _dir: tempfile::TempDir,
}

impl Pages {
    fn new(glass: bool) -> Option<Self> {
        let sftp = SftpServer::start()?;
        let dir = private_dir();
        let servers = vec![server("a", "Alpha", false), server("b", "Bravo", false)];
        let mut rt = runtime_sized(dir.path(), servers, 1100.);
        rt.update(|s, _| s.ws.appearance.settings.glass.enabled = glass);
        Some(Self {
            rt,
            sftp,
            _dir: dir,
        })
    }

    /// Shows server `id` in `state` and lets what moves end.
    fn put(&mut self, id: &str, state: &str) {
        self.change(id, state);
        self.rt.frame(1.);
        self.rt.frame(1.);
    }

    /// Shows server `id` in `state`, as a press or a key would.
    fn change(&mut self, id: &str, state: &str) {
        let session = self.sftp.session.clone();
        self.rt.update(|s: &mut App, tx| {
            tx.animated();
            let ws = &mut s.ws;
            ws.connections.remove(id);
            if state == "none" {
                ws.selected = None;
                return;
            }
            ws.select(id);
            let connecting = |since| Connection::Connecting {
                attempt: 1,
                cancel: ConnectCancel::new(),
                since,
            };
            let connection = match state {
                "idle" => return,
                "connecting" => connecting(Instant::now()),
                "cancellable" => {
                    connecting(Instant::now() - crate::workspace::CONNECT_CANCEL_DELAY)
                }
                "disconnecting" => Connection::Disconnecting,
                "failed" => Connection::Error(Error::ConnectFailed {
                    status: None,
                    stderr: "ssh: connect to host failed".into(),
                }),
                "refused" => Connection::Error(Error::AuthFailed {
                    status: crate::workspace::exit_status_one(),
                    stderr: "Permission denied".into(),
                }),
                view => {
                    let view = if view == "files" {
                        SessionView::Files
                    } else {
                        SessionView::Terminal
                    };
                    let files = ws.new_files(id, id, session.clone(), "/".into());
                    connected(&session, view, files)
                }
            };
            ws.connections.insert(id.into(), connection);
        });
    }

    /// The elements of the page, those that are leaving included.
    fn page(&self) -> Vec<ElementInfo> {
        let elements = self.rt.elements();
        let main = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("main") && !e.exiting)
            .expect("the page's place never goes");
        let inside = format!("{}/", main.path);
        elements
            .iter()
            .filter(|e| e.path.starts_with(&inside) && e.opacity > 0.)
            .cloned()
            .collect()
    }

    /// Checks the first frames of a change for anything that is leaving.
    fn assert_clean(&mut self, change: &str) {
        for frame in 0..4 {
            let leaving: Vec<_> = self
                .page()
                .into_iter()
                .filter(|e| e.exiting)
                .map(|e| (e.path, e.text))
                .collect();
            assert!(leaving.is_empty(), "{change}, frame {frame}: {leaving:#?}");
            self.rt.frame(1. / 60.);
        }
    }

    fn texts(&self) -> Vec<String> {
        self.page().into_iter().filter_map(|e| e.text).collect()
    }
}

/// Selecting another server, from every state to every state.
fn select_across_states(glass: bool) {
    let Some(mut p) = Pages::new(glass) else {
        return;
    };
    for from in STATES {
        for to in STATES.into_iter().filter(|to| *to != "none") {
            p.put("b", to);
            p.put("a", from);
            let change = format!("{from} to {to}, glass {glass}");
            p.rt.click(&select_key("b"));
            p.rt.frame(0.);
            let texts = p.texts();
            assert!(texts.iter().any(|t| t == "Bravo"), "{change}: {texts:?}");
            assert!(!texts.iter().any(|t| t.contains("Alpha")), "{change}");
            if glass {
                let faint = p.page().into_iter().find(|e| {
                    matches!(e.key.as_deref(), Some("page/session" | "page/details"))
                        && e.opacity < 1.
                });
                assert!(faint.is_none(), "{change}: {faint:?}");
            }
            p.assert_clean(&change);
        }
    }
}

#[test]
fn another_server_replaces_the_page_at_once() {
    select_across_states(false);
}

#[test]
fn another_server_replaces_the_page_at_once_on_glass() {
    select_across_states(true);
}

/// The selected server connecting, failing, disconnecting or going away.
#[test]
fn a_change_of_state_replaces_the_page_at_once() {
    for glass in [false, true] {
        let Some(mut p) = Pages::new(glass) else {
            return;
        };
        for from in STATES {
            for to in STATES {
                p.put("a", from);
                p.change("a", to);
                p.assert_clean(&format!("{from} to {to}, glass {glass}"));
            }
        }
    }
}

/// Under Reduce Motion no part of the new page fades in either.
#[test]
fn reduce_motion_shows_the_new_page_whole() {
    let Some(mut p) = Pages::new(false) else {
        return;
    };
    p.rt.set_system_reduced_motion(true);
    for from in STATES {
        for to in STATES.into_iter().filter(|to| *to != "none") {
            p.put("b", to);
            p.put("a", from);
            p.rt.click(&select_key("b"));
            p.rt.frame(0.);
            let faint = p.page().into_iter().find(|e| {
                let part = e.text.is_some();
                part && e.opacity < 1.
            });
            assert!(faint.is_none(), "{from} to {to}: {faint:?}");
            p.assert_clean(&format!("{from} to {to}"));
        }
    }
}

/// The SSH details and the warning come and go above other parts of the page.
#[test]
fn parts_of_the_details_page_come_and_go_at_once() {
    let Some(mut p) = Pages::new(false) else {
        return;
    };
    p.put("a", "failed");
    for change in ["SSH details shown", "SSH details hidden"] {
        p.rt.click("stderr");
        p.rt.frame(0.);
        p.assert_clean(change);
        p.rt.frame(1.);
    }
    for warned in [true, false] {
        p.rt.update(|s, tx| {
            tx.animated();
            let warnings = &mut s.ws.warnings;
            warnings.remove("a");
            if warned {
                warnings.insert("a".into(), "The configuration changed.".into());
            }
        });
        p.assert_clean(&format!("warned {warned}"));
        p.rt.frame(1.);
    }
    for shown in [false, true] {
        p.rt.update(|s, tx| {
            tx.animated();
            s.ws.sidebar_visible = shown;
        });
        p.assert_clean(&format!("sidebar {shown}"));
        p.rt.frame(1.);
    }
}

fn type_text(rt: &mut Runtime<App>, text: &str) {
    press(rt, rune::Key::Text(text.into()), rune::Mods::NONE);
}

fn prompt(rt: &mut Runtime<App>, kind: askpass::Kind) {
    let request = askpass::Request::fake("ana@b.example", "Prompt", kind);
    rt.state.ws.inbox.push(Event::Prompt(request));
    frames(rt, 3);
}

/// The focus and what is being typed outlive a change of the page behind them.
#[test]
fn typing_survives_a_change_of_the_page() {
    let Some(mut p) = Pages::new(false) else {
        return;
    };
    for state in STATES {
        p.put("a", "idle");
        p.rt.update(|s, tx| s.ws.open_form(Some("a"), tx));
        frames(&mut p.rt, 3);
        let name = form::input_key(form::Field::Name);
        assert_eq!(p.rt.focused_key().as_deref(), Some(name.as_str()));
        type_text(&mut p.rt, "X");
        p.change("a", state);
        frames(&mut p.rt, 3);
        assert_eq!(
            p.rt.focused_key().as_deref(),
            Some(name.as_str()),
            "{state}"
        );
        type_text(&mut p.rt, "Y");
        let typed = p.rt.state.ws.editing().unwrap().value(form::Field::Name);
        assert!(typed.contains("XY"), "{state}: {typed}");
        p.rt.click(dialogs::CANCEL);
        p.rt.frame(1.);

        p.put("a", "connecting");
        prompt(&mut p.rt, askpass::Kind::Password);
        type_text(&mut p.rt, "se");
        p.change("a", state);
        frames(&mut p.rt, 3);
        assert_eq!(p.rt.focused_key().as_deref(), Some(dialogs::PROMPT_INPUT));
        type_text(&mut p.rt, "cret");
        let Some(crate::workspace::Dialog::Prompt(open)) = &p.rt.state.ws.dialog else {
            panic!("the prompt stays");
        };
        assert_eq!(open.input.as_ref().unwrap().text, "secret", "{state}");
        p.rt.click(dialogs::CANCEL);
        p.rt.frame(1.);
    }
}

/// A control both pages of the same kind have keeps the focus.
#[test]
fn the_activity_button_keeps_the_focus_between_pages_of_a_kind() {
    let Some(mut p) = Pages::new(false) else {
        return;
    };
    for (from, to) in [
        ("idle", "connecting"),
        ("connecting", "failed"),
        ("refused", "idle"),
        ("files", "terminal"),
        ("terminal", "files"),
    ] {
        p.put("b", to);
        p.put("a", from);
        p.rt.update(|_, tx| tx.focus(crate::dock::TOGGLE, true));
        frames(&mut p.rt, 2);
        assert_eq!(p.rt.focused_key().as_deref(), Some(crate::dock::TOGGLE));
        p.rt.update(|s, _| s.ws.select("b"));
        frames(&mut p.rt, 2);
        assert_eq!(
            p.rt.focused_key().as_deref(),
            Some(crate::dock::TOGGLE),
            "{from} to {to}"
        );
    }
}

/// One dialog following another takes its place in the same overlay: a password
/// after an unknown host key, or a prompt that waited for the form.
#[test]
fn a_dialog_replaces_the_one_before_it_at_once() {
    let Some(mut p) = Pages::new(false) else {
        return;
    };
    let leaving = |p: &Pages| -> Vec<_> {
        let elements = p.rt.elements().into_iter();
        elements
            .filter(|e| e.exiting && e.opacity > 0. && e.path.contains("dialog"))
            .map(|e| (e.path, e.text))
            .collect()
    };
    p.put("a", "connecting");
    let host_key = || askpass::Kind::HostKeyConfirm {
        fingerprint: "SHA256:invented".into(),
    };
    for first in ["host key", "form", "delete"] {
        match first {
            "host key" => prompt(&mut p.rt, host_key()),
            "form" => p.rt.update(|s, tx| s.ws.open_form(Some("a"), tx)),
            _ => p.rt.update(|s, tx| s.ws.open_delete("a".into(), tx)),
        }
        frames(&mut p.rt, 30);
        prompt(&mut p.rt, askpass::Kind::Password);
        assert!(p.rt.find(dialogs::PROMPT_INPUT).is_none(), "{first}");
        if first == "host key" {
            // Return was meant for something else when it comes this early. The
            // time is set, so a slow machine can't end the guard.
            let asked = |p: &mut Pages, since: Instant| {
                p.rt.update(move |s, _| match &mut s.ws.dialog {
                    Some(Dialog::Prompt(prompt)) if prompt.input.is_none() => prompt.since = since,
                    _ => panic!("trusted at once"),
                });
            };
            let guard = crate::mcp::live::APPROVAL_GUARD;
            asked(&mut p, Instant::now() + 1000 * guard);
            press(&mut p.rt, Key::Enter, Mods::NONE);
            p.rt.click(dialogs::CONFIRM);
            asked(&mut p, Instant::now() - guard);
            p.rt.click(dialogs::CONFIRM);
        } else {
            p.rt.click(dialogs::CANCEL);
        }
        for frame in 0..4 {
            p.rt.frame(1. / 60.);
            let leaving = leaving(&p);
            assert!(leaving.is_empty(), "{first}, frame {frame}: {leaving:#?}");
        }
        assert_eq!(p.rt.focused_key().as_deref(), Some(dialogs::PROMPT_INPUT));
        p.rt.click(dialogs::CANCEL);
        p.rt.frame(1.);
        p.rt.frame(1.);
    }
}

/// The conflict of an edit comes up on its own, while the user may be typing.
#[test]
fn return_leaves_an_edited_file_that_changed_on_the_server() {
    let Some(mut p) = Pages::new(false) else {
        return;
    };
    p.rt.update(|s, tx| {
        let target = edit::Target::new(&s.ws.servers[0], "/srv/notes.txt".into());
        let stamp = edit::Stamp {
            size: 1,
            mtime: std::time::SystemTime::UNIX_EPOCH,
        };
        let conflict = EditDialog::Conflict(target, Some(stamp));
        s.ws.open_dialog(Dialog::Edit(conflict), tx);
    });
    frames(&mut p.rt, 2);
    assert_eq!(
        p.rt.focused_key().as_deref(),
        Some(crate::files::edits::CANCEL)
    );
    press(&mut p.rt, Key::Enter, Mods::NONE);
    assert!(p.rt.state.ws.dialog.is_none());
}
