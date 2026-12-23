//! The live controls on Rune's headless runtime, and the approval guard against
//! the keyboard: Rune presses the focused control on Return in the whole
//! window.

use std::{
    path::Path,
    time::{Duration, Instant, SystemTime},
};

use rune::{Key, KeyEvent, Mods, Runtime};
use tokio::sync::oneshot::{self, error::TryRecvError};
use vela_mcp::{McpConfig, ServerMcpPolicy, config::ServerAvailability, executor::ApprovalPreview};
use vela_mcp_host::{
    broker::{Activity, Answer, Approval, Broker, Status},
    text::Filter,
};

use super::{
    live::{
        ACTIVITY, ACTIVITY_DISMISS, ADD_REASON, AGENTS, APPROVAL, APPROVAL_GUARD, GRANTS, Grant,
        KILL, NEXT, OVERLAY, REASON, TARGET, TEMPORARY, TEMPORARY_COUNT, deny_key, filter_key,
        revoke_key,
    },
    tests::{private_dir, settled},
};
use crate::{
    App,
    settings::nav,
    sidebar,
    tests::{click_at, focus, frames, rect, server},
    workspace::Dialog,
};

type Reply = oneshot::Receiver<Answer>;

fn config() -> McpConfig {
    McpConfig {
        enabled: true,
        servers: [(
            "srv".into(),
            ServerMcpPolicy {
                availability: ServerAvailability::ConnectedOnly,
                profile_id: "supervised".into(),
                ..Default::default()
            },
        )]
        .into(),
        ..Default::default()
    }
}

/// A window with MCP on and its broker listening in `dir`.
fn open(dir: &Path) -> (Runtime<App>, Broker) {
    vela_mcp::config::save(dir, &config()).unwrap();
    let rt = settled(dir, vec![server("srv", "API", false)]);
    let broker = rt.state.ws.mcp_live.broker.clone();
    assert_eq!(broker.state().config, config());
    (rt, broker)
}

fn request_with(broker: &Broker, preview: ApprovalPreview) -> (u64, Reply) {
    broker.preview_approval(Approval {
        id: 0,
        agent: "Test agent".into(),
        server: "API".into(),
        deadline: Instant::now() + Duration::from_secs(180),
        rollback: true,
        preview,
    })
}

fn request(broker: &Broker, target: &str) -> (u64, Reply) {
    request_with(
        broker,
        ApprovalPreview {
            server_id: "srv".into(),
            operation: "fs_write".into(),
            paths: vec![target.to_owned()],
            ..Default::default()
        },
    )
}

/// Shows what changed in the broker.
fn show(rt: &mut Runtime<App>) {
    rt.update(|_, _| {});
    frames(rt, 4);
}

/// Lets the guard of the request on screen end.
fn arm(rt: &mut Runtime<App>) {
    show(rt);
    rt.state.ws.mcp_live.expire_guard();
    show(rt);
}

fn event(key: Key) -> KeyEvent {
    KeyEvent {
        key,
        mods: Mods::NONE,
    }
}

fn press(rt: &mut Runtime<App>, key: Key) {
    rt.key(event(key.clone()));
    frames(rt, 2);
    rt.key_up(event(key));
    frames(rt, 2);
}

fn space() -> Key {
    Key::Text(" ".into())
}

#[track_caller]
fn waiting(reply: &mut Reply) {
    let answer = reply.try_recv();
    assert!(matches!(answer, Err(TryRecvError::Empty)), "{answer:?}");
}

#[test]
fn the_guard_lasts_700_ms() {
    assert_eq!(APPROVAL_GUARD, Duration::from_millis(700));
}

#[cfg(unix)]
#[test]
fn saves_publish_to_the_running_broker_and_closing_removes_the_socket() {
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};

    use crate::tests::settle;

    let dir = private_dir();
    let socket = dir.path().join("mcp.sock");
    let mut rt = settled(dir.path(), vec![server("srv", "API", false)]);
    assert!(!socket.exists());
    rt.update(|s, tx| s.ws.save_mcp(false, tx, |saved| *saved = config()));
    settle(&mut rt, |app| {
        app.ws.mcp_live.broker.state().config == config()
    });
    let started = Instant::now();
    while !socket.exists() {
        assert!(started.elapsed() < Duration::from_secs(5), "no socket");
        std::thread::sleep(Duration::from_millis(5));
    }
    let metadata = std::fs::symlink_metadata(&socket).unwrap();
    assert!(metadata.file_type().is_socket());
    assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    rt.update(|s, tx| {
        s.ws.save_mcp(false, tx, |config| {
            config.share_ui_context = true;
            config.approval_timeout_secs = 90;
            config.rollback.retention_hours = 12;
            config.servers.get_mut("srv").unwrap().availability = ServerAvailability::OnDemandAsk;
        })
    });
    settle(&mut rt, |app| {
        app.ws.mcp_live.broker.state().config.approval_timeout_secs == 90
    });
    let saved = vela_mcp::config::load(dir.path()).unwrap();
    assert_eq!(rt.state.ws.mcp_live.broker.state().config, saved);
    assert!(saved.share_ui_context);

    rt.state.ws.begin_quit();
    rt.state.ws.take_shutdown().unwrap().wait();
    assert!(!socket.exists());
}

/// Settings is modal: a request over it answers clicks, and the field being
/// typed in keeps the focus.
#[test]
fn requests_show_over_settings_without_taking_the_focus() {
    let dir = private_dir();
    let (mut rt, broker) = open(dir.path());
    press(&mut rt, Key::Command(','));
    frames(&mut rt, 40);
    focus(&mut rt, nav::SEARCH);
    let (first, mut first_reply) =
        request(&broker, &format!("/tmp/{}first", "archive/".repeat(400)));
    let (second, mut second_reply) = request(&broker, "/tmp/second");
    show(&mut rt);
    assert!(rt.find(APPROVAL).is_some());
    assert_eq!(rt.focused_key().as_deref(), Some(nav::SEARCH));

    // The whole path is in a card that scrolls inside the window.
    let (x, y) = rt.find(TARGET).unwrap();
    rt.pointer_move(x, y);
    frames(&mut rt, 60);
    let card = rect(&rt, super::TIP);
    assert!(card[2] <= 480. && card[3] == 350., "{card:?}");
    assert!(card[0] >= 0. && card[0] + card[2] <= 1100., "{card:?}");
    assert!(card[1] >= 0. && card[1] + card[3] <= 700., "{card:?}");
    rt.pointer_move(1., 1.);
    let started = Instant::now();
    while rt.find(super::TIP).is_some() {
        assert!(started.elapsed() < Duration::from_secs(5), "the card stays");
        std::thread::sleep(Duration::from_millis(20));
        frames(&mut rt, 4);
    }

    rt.click(NEXT);
    show(&mut rt);
    assert_eq!(rt.state.ws.mcp_live.selected(), Some(second));
    arm(&mut rt);
    rt.click(&Grant::Session.key(second, true));
    assert!(matches!(second_reply.try_recv(), Ok(Answer::Session)));
    arm(&mut rt);
    rt.click(&Grant::Once.key(first, true));
    assert!(matches!(first_reply.try_recv(), Ok(Answer::Once)));
    show(&mut rt);
    assert!(rt.find(APPROVAL).is_none());
    assert_eq!(rt.focused_key().as_deref(), Some(nav::SEARCH));

    let (denied, mut denied_reply) = request(&broker, "/tmp/deny");
    let (saved, mut saved_reply) = request(&broker, "/tmp/save");
    show(&mut rt);
    rt.click(NEXT);
    arm(&mut rt);
    rt.click(&Grant::Save.key(saved, true));
    assert!(matches!(saved_reply.try_recv(), Ok(Answer::Save)));
    show(&mut rt);
    rt.click(ADD_REASON);
    frames(&mut rt, 2);
    assert_eq!(rt.focused_key().as_deref(), Some(REASON));
    press(&mut rt, Key::Text("Wait for maintenance".into()));
    rt.click(&deny_key(denied));
    assert!(
        matches!(denied_reply.try_recv(), Ok(Answer::Deny(reason)) if reason == "Wait for maintenance")
    );
    assert!(broker.state().pending().is_empty());
    assert!(rt.state.ws.settings_page.open);
}

#[test]
fn escape_closes_the_reason_and_gives_the_focus_back() {
    let dir = private_dir();
    let (mut rt, broker) = open(dir.path());
    focus(&mut rt, &sidebar::select_key("srv"));
    let (_, mut reply) = request(&broker, "/tmp/deny");
    show(&mut rt);
    rt.click(ADD_REASON);
    frames(&mut rt, 2);
    assert_eq!(rt.focused_key().as_deref(), Some(REASON));
    press(&mut rt, Key::Escape);
    assert!(!rt.state.ws.mcp_live.denial_open());
    // The click had moved it to the button.
    assert_eq!(rt.focused_key().as_deref(), Some(ADD_REASON));
    assert!(rt.find(APPROVAL).is_some());
    waiting(&mut reply);

    // From elsewhere, Escape closes the reason before anything else.
    rt.click(ADD_REASON);
    frames(&mut rt, 2);
    focus(&mut rt, &sidebar::select_key("srv"));
    press(&mut rt, Key::Escape);
    assert!(!rt.state.ws.mcp_live.denial_open());
    waiting(&mut reply);
}

#[cfg(unix)]
#[test]
fn a_server_that_connects_leaves_the_keys_to_the_reason() {
    use crate::{
        test_support::SftpServer,
        workspace::{Connection, Event},
    };
    use vela_core::ConnectCancel;

    let Some(sftp) = SftpServer::start() else {
        return;
    };
    let dir = private_dir();
    let (mut rt, broker) = open(dir.path());
    let cancel = ConnectCancel::new();
    let connecting = Connection::Connecting {
        attempt: 7,
        cancel: cancel.clone(),
        since: Instant::now(),
    };
    rt.update(move |s, _| {
        s.ws.select("srv");
        s.ws.connections.insert("srv".into(), connecting);
    });
    let (_, _reply) = request(&broker, "/tmp/deny");
    show(&mut rt);
    rt.click(ADD_REASON);
    frames(&mut rt, 2);
    let connected = Event::Connected {
        id: "srv".into(),
        attempt: 7,
        cancel,
        destination: String::new(),
        socket: None,
        result: Ok((sftp.session.clone(), dir.path().to_owned())),
    };
    rt.update(move |s, tx| s.ws.apply(connected, tx));
    frames(&mut rt, 2);
    assert!(matches!(
        rt.state.ws.connections["srv"],
        Connection::Connected { .. }
    ));
    assert_eq!(rt.focused_key().as_deref(), Some(REASON));
}

#[test]
fn the_selected_request_and_its_reason_stay_when_an_earlier_one_leaves() {
    let dir = private_dir();
    let (mut rt, broker) = open(dir.path());
    let (first, _first) = request(&broker, "/tmp/a");
    let (second, mut second_reply) = request(&broker, "/tmp/b");
    let (third, mut third_reply) = request(&broker, "/tmp/c");
    show(&mut rt);
    rt.click(NEXT);
    show(&mut rt);
    rt.click(ADD_REASON);
    frames(&mut rt, 2);
    press(&mut rt, Key::Text("Wait".into()));

    broker.answer(first, Answer::Deny(String::new()));
    show(&mut rt);
    assert_eq!(rt.state.ws.mcp_live.selected(), Some(second));
    assert_eq!(rt.state.ws.mcp_live.reason().unwrap().text, "Wait");
    rt.click(&deny_key(second));
    assert!(matches!(second_reply.try_recv(), Ok(Answer::Deny(reason)) if reason == "Wait"));
    show(&mut rt);
    waiting(&mut third_reply);
    assert_eq!(rt.state.ws.mcp_live.selected(), Some(third));
    assert!(!rt.state.ws.mcp_live.denial_open());
}

#[test]
fn grants_ignore_clicks_during_the_guard_and_deny_does_not() {
    let dir = private_dir();
    let (mut rt, broker) = open(dir.path());
    let (first, mut first_reply) = request(&broker, "/tmp/first");
    let (second, mut second_reply) = request(&broker, "/tmp/second");
    let (third, mut third_reply) = request(&broker, "/tmp/third");
    show(&mut rt);
    for grant in [Grant::Once, Grant::Session, Grant::Save] {
        assert!(rt.find(&grant.key(first, true)).is_none());
        rt.click(&grant.key(first, false));
    }
    waiting(&mut first_reply);
    arm(&mut rt);
    rt.click(&Grant::Once.key(first, true));
    assert!(matches!(first_reply.try_recv(), Ok(Answer::Once)));

    // The next request starts guarded again, in the same place.
    show(&mut rt);
    rt.click(&Grant::Once.key(second, false));
    waiting(&mut second_reply);
    arm(&mut rt);
    // So does the one that Next brings into view.
    rt.click(NEXT);
    show(&mut rt);
    rt.click(&Grant::Once.key(third, false));
    waiting(&mut third_reply);
    arm(&mut rt);
    rt.click(&Grant::Once.key(third, true));
    assert!(matches!(third_reply.try_recv(), Ok(Answer::Once)));

    show(&mut rt);
    rt.click(&deny_key(second));
    assert!(matches!(second_reply.try_recv(), Ok(Answer::Deny(reason)) if reason.is_empty()));
    assert!(broker.state().pending().is_empty());
}

/// The handler itself refuses, whatever calls it.
#[test]
fn a_grant_checks_the_guard_and_the_request_on_screen() {
    let dir = private_dir();
    let (mut rt, broker) = open(dir.path());
    let (first, mut first_reply) = request(&broker, "/tmp/first");
    let (second, mut second_reply) = request(&broker, "/tmp/second");
    // Before it was ever drawn.
    rt.update(move |s, tx| s.ws.grant_approval(first, Grant::Once, tx));
    waiting(&mut first_reply);
    show(&mut rt);
    rt.update(move |s, tx| s.ws.grant_approval(first, Grant::Once, tx));
    waiting(&mut first_reply);
    arm(&mut rt);
    rt.update(move |s, tx| s.ws.grant_approval(second, Grant::Once, tx));
    waiting(&mut second_reply);
    rt.update(move |s, tx| s.ws.grant_approval(first, Grant::Once, tx));
    assert!(matches!(first_reply.try_recv(), Ok(Answer::Once)));
}

#[test]
fn return_and_space_approve_nothing_when_a_request_appears() {
    let dir = private_dir();
    let (mut rt, broker) = open(dir.path());
    let (id, mut reply) = request(&broker, "/tmp/enter");
    show(&mut rt);
    for armed in [false, true] {
        if armed {
            arm(&mut rt);
        }
        // Nothing has the focus, and a request never takes it.
        for key in [Key::Enter, space()] {
            press(&mut rt, key.clone());
            for _ in 0..5 {
                rt.repeat_key(event(key.clone()));
                frames(&mut rt, 1);
            }
            rt.key_up(event(key));
            frames(&mut rt, 2);
        }
        waiting(&mut reply);
        assert_eq!(rt.focused_key(), None);
    }
    // The guarded buttons don't take the focus either.
    let (second, mut second_reply) = request(&broker, "/tmp/second");
    rt.click(&deny_key(id));
    show(&mut rt);
    for grant in [Grant::Once, Grant::Session, Grant::Save] {
        let key = grant.key(second, false);
        focus(&mut rt, &key);
        assert_ne!(rt.focused_key(), Some(key));
        press(&mut rt, Key::Enter);
        press(&mut rt, space());
    }
    waiting(&mut second_reply);
}

/// Rune hands the focus of a control that goes away to a neighbour. While a
/// request shows, it must not reach one of its buttons.
#[test]
fn the_focus_of_a_control_that_goes_away_does_not_reach_a_request() {
    let dir = private_dir();
    let (mut rt, broker) = open(dir.path());
    let (first, mut first_reply) = request(&broker, "/tmp/first");
    let (_, _second) = request(&broker, "/tmp/second");
    arm(&mut rt);
    // Next goes when the queue has one request left.
    focus(&mut rt, NEXT);
    let queue = broker.state().pending();
    broker.answer(queue[1].id, Answer::Deny(String::new()));
    show(&mut rt);
    assert!(rt.find(NEXT).is_none());
    assert_eq!(rt.focused_key(), None);
    // A control outside the request goes away.
    rt.state.ws.config_error = None;
    focus(&mut rt, &sidebar::select_key("srv"));
    rt.state.ws.servers.clear();
    show(&mut rt);
    assert_eq!(rt.focused_key(), None);
    for key in [Key::Enter, space()] {
        press(&mut rt, key);
    }
    waiting(&mut first_reply);
    // Nor does it leave a request that was just answered for what is behind.
    let deny = deny_key(first);
    focus(&mut rt, &deny);
    press(&mut rt, Key::Enter);
    assert!(matches!(first_reply.try_recv(), Ok(Answer::Deny(_))));
    show(&mut rt);
    assert!(rt.find(APPROVAL).is_none());
    assert_eq!(rt.focused_key(), None);
}

/// Return and Space stay down while requests change under them.
#[test]
fn a_held_key_does_not_approve_the_request_that_replaces_another() {
    let dir = private_dir();
    let (mut rt, broker) = open(dir.path());
    for key in [Key::Enter, space()] {
        let (first, mut first_reply) = request(&broker, "/tmp/first");
        let (second, mut second_reply) = request(&broker, "/tmp/second");
        arm(&mut rt);
        focus(&mut rt, &Grant::Once.key(first, true));
        if key == Key::Enter {
            // Return approves the first on key-down…
            rt.key(event(key.clone()));
            frames(&mut rt, 2);
            assert!(matches!(first_reply.try_recv(), Ok(Answer::Once)));
        } else {
            // …and Space on key-up, which comes after the first has gone.
            rt.key(event(key.clone()));
            frames(&mut rt, 1);
            broker.answer(first, Answer::Deny(String::new()));
        }
        show(&mut rt);
        assert_eq!(rt.state.ws.mcp_live.selected(), Some(second));
        for _ in 0..5 {
            rt.repeat_key(event(key.clone()));
            frames(&mut rt, 1);
        }
        arm(&mut rt);
        for _ in 0..5 {
            rt.repeat_key(event(key.clone()));
            frames(&mut rt, 1);
        }
        rt.key_up(event(key.clone()));
        frames(&mut rt, 2);
        waiting(&mut second_reply);
        // Nor does a fresh press: the focus left with the first request.
        press(&mut rt, key);
        waiting(&mut second_reply);
        rt.click(&deny_key(second));
        show(&mut rt);
    }
}

#[test]
fn a_mouse_press_does_not_reach_across_the_guard_or_another_request() {
    let dir = private_dir();
    let (mut rt, broker) = open(dir.path());
    let (first, mut first_reply) = request(&broker, "/tmp/first");
    show(&mut rt);
    frames(&mut rt, 20);
    // Down during the guard, up after it.
    let (x, y) = rt.find(&Grant::Once.key(first, false)).unwrap();
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    arm(&mut rt);
    rt.pointer_up(x, y);
    frames(&mut rt, 2);
    waiting(&mut first_reply);

    // Down on one request, up on the next, after its guard.
    let (second, mut second_reply) = request(&broker, "/tmp/second");
    show(&mut rt);
    let (x, y) = rt.find(&Grant::Once.key(first, true)).unwrap();
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    broker.answer(first, Answer::Deny(String::new()));
    arm(&mut rt);
    assert_eq!(rt.find(&Grant::Once.key(second, true)), Some((x, y)));
    rt.pointer_up(x, y);
    frames(&mut rt, 2);
    waiting(&mut second_reply);
}

#[test]
fn a_dialog_hides_the_request_and_the_guard_starts_over_after_it() {
    let dir = private_dir();
    let (mut rt, broker) = open(dir.path());
    let (id, mut reply) = request(&broker, "/tmp/first");
    arm(&mut rt);
    assert!(rt.state.ws.mcp_live.armed(id));
    for mcp in [false, true] {
        if mcp {
            rt.update(|s, tx| s.ws.open_mcp_server("srv".into(), tx));
        } else {
            rt.update(|s, tx| s.ws.open_dialog(Dialog::Delete("srv".into()), tx));
        }
        show(&mut rt);
        assert!(rt.find(APPROVAL).is_none());
        rt.update(move |s, tx| s.ws.grant_approval(id, Grant::Once, tx));
        waiting(&mut reply);
        // Closing the dialog answers nothing.
        press(&mut rt, Key::Escape);
        show(&mut rt);
        assert!(!rt.state.ws.mcp.is_open() && rt.state.ws.dialog.is_none());
        assert!(rt.find(&Grant::Once.key(id, false)).is_some());
        waiting(&mut reply);
        arm(&mut rt);
    }
}

/// Requests that end without an answer (a timeout, an agent that leaves or
/// the MCP switch) leave the screen; none of it allows them.
#[test]
fn requests_that_end_by_themselves_leave_the_screen() {
    let dir = private_dir();
    let (mut rt, broker) = open(dir.path());
    let (first, mut first_reply) = request(&broker, "/tmp/first");
    let (second, mut second_reply) = request(&broker, "/tmp/second");
    arm(&mut rt);
    let key = Grant::Once.key(first, true);
    focus(&mut rt, &key);
    broker.kill();
    show(&mut rt);
    assert!(rt.find(APPROVAL).is_none());
    press(&mut rt, Key::Enter);
    rt.update(move |s, tx| {
        for id in [first, second] {
            s.ws.grant_approval(id, Grant::Once, tx);
        }
    });
    for reply in [&mut first_reply, &mut second_reply] {
        assert!(matches!(reply.try_recv(), Err(TryRecvError::Closed)));
    }

    let (_, mut reply) = request(&broker, "/tmp/third");
    show(&mut rt);
    assert!(rt.find(APPROVAL).is_some());
    let mut off = config();
    off.enabled = false;
    broker.configure(off);
    show(&mut rt);
    assert!(rt.find(APPROVAL).is_none());
    assert!(!matches!(
        reply.try_recv(),
        Ok(Answer::Once | Answer::Session | Answer::Save)
    ));
}

#[test]
fn return_outside_the_reason_does_nothing_and_inside_it_denies() {
    let dir = private_dir();
    let (mut rt, broker) = open(dir.path());
    let (_, mut reply) = request(&broker, "/tmp/enter");
    arm(&mut rt);
    press(&mut rt, Key::Enter);
    waiting(&mut reply);
    rt.click(ADD_REASON);
    frames(&mut rt, 2);
    press(&mut rt, Key::Text("Not now".into()));
    press(&mut rt, Key::Enter);
    assert!(matches!(reply.try_recv(), Ok(Answer::Deny(reason)) if reason == "Not now"));
}

/// The complete command wraps inside the box, however long a word is.
#[test]
fn a_command_shows_whole() {
    let dir = private_dir();
    let (mut rt, broker) = open(dir.path());
    let command = format!("echo {} && sudo rm -r /srv/last", "x".repeat(3000));
    let (id, _reply) = request_with(
        &broker,
        ApprovalPreview {
            server_id: "srv".into(),
            operation: "exec_command".into(),
            command: Some(command.clone()),
            warnings: (0..12).map(|index| format!("Warning {index}")).collect(),
            ..Default::default()
        },
    );
    show(&mut rt);
    let code = rect(&rt, &format!("{}/{id}", super::live::CODE));
    let line = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some(command.as_str()))
        .expect("the whole command");
    assert!(line.rect[0] >= code[0] && line.rect[0] + line.rect[2] <= code[0] + code[2]);
    assert!(line.rect[3] > 144. && code[3] <= 144., "it scrolls");
    assert!(!line.text_cut);
    // Every warning, as well.
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("Warning 11"))
    );
}

#[test]
fn deny_sits_apart_and_the_grants_stay_together_when_they_wrap() {
    let dir = private_dir();
    let (mut rt, broker) = open(dir.path());
    let (id, _reply) = request(&broker, "/tmp/layout");
    show(&mut rt);
    frames(&mut rt, 20);
    let grants = |rt: &Runtime<App>| {
        [Grant::Save, Grant::Session, Grant::Once].map(|grant| rect(rt, &grant.key(id, false)))
    };
    let (deny, panel) = (rect(&rt, &deny_key(id)), rect(&rt, APPROVAL));
    let [save, session, once] = grants(&rt);
    assert_eq!((deny[3], once[3]), (28., 28.));
    assert!(save[0] - (deny[0] + deny[2]) >= 12., "{deny:?} {save:?}");
    assert_eq!(deny[1], save[1]);
    assert!(save[0] + save[2] + 6. <= session[0] + 0.5);
    assert!(session[0] + session[2] + 6. <= once[0] + 0.5);
    assert!(once[0] + once[2] <= panel[0] + panel[2]);

    rt.set_viewport((420., 700.), 1.);
    show(&mut rt);
    frames(&mut rt, 20);
    let (deny, panel, group) = (
        rect(&rt, &deny_key(id)),
        rect(&rt, APPROVAL),
        rect(&rt, GRANTS),
    );
    let [save, _, once] = grants(&rt);
    let right = panel[0] + panel[2];
    assert!(save[1] >= deny[1] + deny[3], "{deny:?} {save:?}");
    assert!(once[0] + once[2] <= right && right - (once[0] + once[2]) < 16.);
    assert!(group[0] >= panel[0]);
}

#[test]
fn the_activity_popover_filters_and_revokes_and_disconnects() {
    let dir = private_dir();
    let (mut rt, broker) = open(dir.path());
    let (_, mut pending) = request(&broker, "/tmp/kill");
    broker.record(Activity {
        id: 23,
        time: SystemTime::now(),
        agent: "Test agent".into(),
        server: "API".into(),
        server_id: Some("srv".into()),
        identity: None,
        operation: "fs_patch".into(),
        target: "/tmp/file".into(),
        status: Status::Blocked,
        detail: "Some edits haven’t been uploaded.".into(),
        backup_id: None,
        restoring: false,
    });
    show(&mut rt);
    rt.click(AGENTS);
    show(&mut rt);
    assert!(rt.find(ACTIVITY).is_some());
    let row = super::live::activity_key(23);
    assert!(rt.find(&row).is_some());
    rt.click(filter_key(Filter::Approved));
    show(&mut rt);
    assert!(rt.find(&row).is_none());
    rt.click(filter_key(Filter::Blocked));
    show(&mut rt);
    assert!(rt.find(&row).is_some());
    assert!(broker.state().conflict.is_some());
    assert!(rt.find(super::live::CONFLICT).is_some());

    assert!(rt.find(TEMPORARY).is_none());
    assert!(rt.find(TEMPORARY_COUNT).is_none());
    let grant = |action: &str, scope: serde_json::Value, minutes: u64| {
        broker.state().jit.grant_scoped_allow(
            "srv",
            action,
            format!("exact:{scope}"),
            SystemTime::now() + Duration::from_secs(minutes * 60),
        )
    };
    let write = grant(
        "fs_write",
        serde_json::json!([["/srv/api/a.toml"], null, null]),
        14,
    );
    let command = grant(
        "exec_command",
        serde_json::json!([["/srv"], "systemctl reload nginx", null]),
        5,
    );
    show(&mut rt);
    assert!(rt.find(TEMPORARY).is_some());
    assert!(rt.find(TEMPORARY_COUNT).is_some());
    rt.click(&revoke_key(command));
    let active: Vec<_> = broker
        .state()
        .jit
        .active(SystemTime::now())
        .iter()
        .map(|grant| grant.id)
        .collect();
    assert_eq!(active, [write]);
    show(&mut rt);
    rt.click(&revoke_key(write));
    show(&mut rt);
    assert_eq!(broker.state().jit.active_count(SystemTime::now()), 0);
    assert!(rt.find(TEMPORARY).is_none());
    assert!(rt.find(TEMPORARY_COUNT).is_none());

    grant(
        "fs_write",
        serde_json::json!([["/srv/api/b.toml"], null, null]),
        14,
    );
    show(&mut rt);
    rt.click(KILL);
    assert!(matches!(pending.try_recv(), Err(TryRecvError::Closed)));
    assert_eq!(broker.state().jit.active_count(SystemTime::now()), 0);
    assert!(
        broker
            .state()
            .history
            .iter()
            .any(|row| row.operation == "Disconnect Agents")
    );

    // Escape or a click outside closes it.
    press(&mut rt, Key::Escape);
    assert!(rt.find(ACTIVITY).is_none());
    rt.click(AGENTS);
    show(&mut rt);
    assert!(rt.find(ACTIVITY_DISMISS).is_some());
    click_at(&mut rt, (20., 500.));
    show(&mut rt);
    assert!(rt.find(ACTIVITY).is_none());
}

// ----- One request after another -----

/// A request with every part, whose texts all carry `mark`.
fn full(mark: &str) -> Approval {
    let diff: String = (0..170).map(|n| format!("+{mark} line {n}\n")).collect();
    Approval {
        id: 0,
        agent: format!("{mark} agent"),
        server: format!("{mark} server"),
        deadline: Instant::now() + Duration::from_secs(180),
        rollback: true,
        preview: ApprovalPreview {
            server_id: "srv".into(),
            operation: "fs_patch".into(),
            paths: vec![format!("/srv/{mark}.conf")],
            unified_diff: Some(diff),
            warnings: vec![format!("{mark} warning"), "ContainsSudo".into()],
            agent_reason: Some(format!("{mark} reason")),
            ..Default::default()
        },
    }
}

/// A request with only what it cannot do without.
fn bare(mark: &str) -> Approval {
    let full = full(mark);
    Approval {
        preview: ApprovalPreview {
            server_id: "srv".into(),
            operation: "fs_delete".into(),
            paths: full.preview.paths,
            ..Default::default()
        },
        ..full
    }
}

/// What is drawn or takes part in the layout, in every layer.
fn present(rt: &Runtime<App>) -> Vec<rune::ElementInfo> {
    let elements = rt.elements();
    let seen = |e: &&rune::ElementInfo| !e.exiting || e.opacity > 0.;
    elements.iter().filter(seen).cloned().collect()
}

/// Checks the first frames after `gone` left: nothing drawn is of it, in the
/// panel or over it, while `next` is whole.
#[track_caller]
fn only(rt: &mut Runtime<App>, change: &str, gone: (u64, &str), next: (u64, &str), whole: bool) {
    rt.frame(0.);
    for frame in 0..20 {
        let drawn = present(rt);
        let old = drawn.iter().find(|e| {
            let of_id = |key: &str| {
                key.starts_with("mcp-") && key.split('/').any(|part| part == gone.0.to_string())
            };
            e.text.as_ref().is_some_and(|text| text.contains(gone.1))
                || e.key.as_deref().is_some_and(of_id)
        });
        assert!(old.is_none(), "{change}, frame {frame}: {old:?}");
        let panel = format!("/{APPROVAL}/");
        let leaving = drawn.iter().find(|e| e.exiting && e.path.contains(&panel));
        assert!(leaving.is_none(), "{change}, frame {frame}: {leaving:?}");
        for part in ["agent", "server", ".conf"] {
            let shown = drawn.iter().find(|e| {
                let text = e.text.as_deref().unwrap_or_default();
                text.contains(next.1) && text.contains(part)
            });
            let shown = shown.unwrap_or_else(|| panic!("{change}, frame {frame}: no {part}"));
            assert!(!whole || shown.opacity == 1., "{change}: {shown:?}");
        }
        let mut moving = drawn.iter().filter(|e| {
            let within = e.path.contains(&panel) || e.key.as_deref() == Some(APPROVAL);
            within && e.rect != e.target
        });
        let moving = moving.next().filter(|_| whole);
        assert!(moving.is_none(), "{change}, frame {frame}: {moving:?}");
        rt.frame(1. / 60.);
    }
}

/// Whatever ends a request, the next one never shows any of it: no text, no
/// button and no hover card, not even fading.
#[test]
fn nothing_of_a_request_shows_with_the_next_one() {
    let dir = private_dir();
    let (mut rt, broker) = open(dir.path());
    for (from, to) in [
        (full as fn(&str) -> Approval, bare as fn(&str) -> Approval),
        (bare, full),
        (full, full),
    ] {
        for change in ["next", "previous", "denied", "granted", "ended", "armed"] {
            let (first, _reply) = broker.preview_approval(from("alpha"));
            let (second, _second_reply) = broker.preview_approval(to("beta"));
            show(&mut rt);
            if change == "armed" {
                // While the buttons of the guard still give way to the others.
                rt.state.ws.mcp_live.expire_guard();
                rt.update(|_, _| {});
                rt.frame(1. / 60.);
            } else {
                arm(&mut rt);
                frames(&mut rt, 30);
            }
            assert_eq!(rt.state.ws.mcp_live.selected(), Some(first));
            if change != "armed" {
                rt.click(ADD_REASON);
                press(&mut rt, Key::Text("alpha note".into()));
                rt.frame(1.);
            }
            match change {
                "next" => rt.click(NEXT),
                "previous" => rt.click(super::live::PREVIOUS),
                "denied" => rt.click(&deny_key(first)),
                "granted" | "armed" => rt.click(&Grant::Once.key(first, true)),
                _ => {
                    broker.answer(first, Answer::Deny(String::new()));
                    rt.update(|_, tx| tx.animated());
                }
            }
            only(&mut rt, change, (first, "alpha"), (second, "beta"), true);
            assert_eq!(rt.state.ws.mcp_live.selected(), Some(second));
            for id in [first, second] {
                broker.answer(id, Answer::Deny(String::new()));
            }
            show(&mut rt);
            frames(&mut rt, 60);
            assert!(rt.find(APPROVAL).is_none());
        }
    }
}

/// The panel fades when the last request ends. One that arrives meanwhile
/// does not bring the ended one back.
#[test]
fn a_request_that_arrives_while_the_panel_leaves_shows_alone() {
    let dir = private_dir();
    let (mut rt, broker) = open(dir.path());
    for frame in 0..8 {
        let (first, _reply) = broker.preview_approval(full("alpha"));
        arm(&mut rt);
        frames(&mut rt, 30);
        rt.click(&deny_key(first));
        frames(&mut rt, frame);
        let (second, _second_reply) = broker.preview_approval(bare("beta"));
        rt.update(|_, tx| tx.animated());
        only(
            &mut rt,
            &format!("{frame} frames later"),
            (first, "alpha"),
            (second, "beta"),
            false,
        );
        broker.answer(second, Answer::Deny(String::new()));
        show(&mut rt);
        frames(&mut rt, 60);
    }
}

/// The hover card with a request's whole path or command goes with it.
#[test]
fn the_hover_card_of_a_request_goes_with_it() {
    let dir = private_dir();
    let (mut rt, broker) = open(dir.path());
    let (first, _reply) = broker.preview_approval(full("alpha"));
    let (second, _second_reply) = broker.preview_approval(full("beta"));
    arm(&mut rt);
    frames(&mut rt, 30);
    let (x, y) = rt.find(TARGET).unwrap();
    rt.pointer_move(x, y);
    frames(&mut rt, 60);
    assert!(rt.find(super::TIP).is_some());
    broker.answer(first, Answer::Deny(String::new()));
    rt.update(|_, tx| tx.animated());
    only(&mut rt, "ended", (first, "alpha"), (second, "beta"), true);
}

/// The parts of one request that come and go leave no copies, and none of them
/// is taken for another.
#[test]
fn the_reason_and_the_steps_come_and_go_at_once() {
    let dir = private_dir();
    let (mut rt, broker) = open(dir.path());
    rt.enable_key_warnings();
    let (first, _reply) = broker.preview_approval(full("alpha"));
    arm(&mut rt);
    frames(&mut rt, 60);
    let check = |rt: &mut Runtime<App>, change: &str| {
        rt.frame(0.);
        for frame in 0..4 {
            let drawn = present(rt);
            let leaving = drawn.iter().find(|e| e.exiting);
            assert!(leaving.is_none(), "{change}, frame {frame}: {leaving:?}");
            assert_eq!(rt.key_warnings(), Some(&[][..]), "{change}");
            rt.frame(1. / 60.);
        }
        frames(rt, 60);
    };
    for change in ["the reason opens", "the reason closes"] {
        rt.click(ADD_REASON);
        check(&mut rt, change);
    }
    let (second, _second_reply) = broker.preview_approval(bare("beta"));
    rt.update(|_, tx| tx.animated());
    check(&mut rt, "another request waits");
    broker.answer(second, Answer::Deny(String::new()));
    rt.update(|_, tx| tx.animated());
    check(&mut rt, "it no longer waits");
    assert_eq!(rt.state.ws.mcp_live.selected(), Some(first));
}

/// Rune still fades under Reduce Motion, so nothing here may: the first frame
/// after a change is the one that stays.
#[test]
fn reduce_motion_shows_and_removes_requests_at_once() {
    let dir = private_dir();
    let (mut rt, broker) = open(dir.path());
    rt.set_system_reduced_motion(true);
    frames(&mut rt, 30);
    let overlay = format!("/{OVERLAY}");
    let drawn = |rt: &Runtime<App>| -> Vec<(String, f32, [f32; 4])> {
        rt.elements()
            .into_iter()
            .filter(|e| e.path.contains(&overlay))
            .map(|e| (e.path, e.opacity, e.rect))
            .collect()
    };
    let check = |rt: &mut Runtime<App>, change: &str| {
        frames(rt, 2);
        let first = drawn(rt);
        frames(rt, 60);
        assert_eq!(first, drawn(rt), "{change}");
        first.len()
    };
    let (first, _reply) = broker.preview_approval(full("alpha"));
    rt.update(|_, tx| tx.animated());
    assert!(check(&mut rt, "a request arrives") > 0);
    rt.state.ws.mcp_live.expire_guard();
    rt.update(|_, tx| tx.animated());
    check(&mut rt, "its guard ends");
    assert!(rt.find(&Grant::Once.key(first, true)).is_some());
    rt.click(ADD_REASON);
    check(&mut rt, "the reason opens");
    let (second, _second_reply) = broker.preview_approval(bare("beta"));
    rt.update(|_, tx| tx.animated());
    check(&mut rt, "another request waits");
    rt.click(&deny_key(first));
    check(&mut rt, "it takes its place");
    rt.click(&deny_key(second));
    assert_eq!(check(&mut rt, "the last request ends"), 0);
    rt.update(|s, tx| {
        s.ws.mcp_live.popover = true;
        tx.animated();
    });
    assert!(check(&mut rt, "the activity opens") > 0);
    rt.click(ACTIVITY_DISMISS);
    assert_eq!(check(&mut rt, "the activity closes"), 0);
}

/// A request that is whole at once is not one that can be granted sooner.
#[test]
fn the_guard_holds_for_its_whole_time_under_reduce_motion() {
    let dir = private_dir();
    let (mut rt, broker) = open(dir.path());
    rt.set_system_reduced_motion(true);
    rt.state.ws.mcp_live.real_guard = true;
    let start = Instant::now();
    let (id, mut reply) = request(&broker, "/tmp/first");
    show(&mut rt);
    let guarded = Grant::Once.key(id, false);
    let (x, y) = rt.find(&guarded).unwrap();
    let answer = loop {
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.update(move |s, tx| s.ws.grant_approval(id, Grant::Once, tx));
        if let Ok(answer) = reply.try_recv() {
            break answer;
        }
        assert!(start.elapsed() < Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(5));
        frames(&mut rt, 1);
    };
    assert!(start.elapsed() >= APPROVAL_GUARD);
    assert!(matches!(answer, Answer::Once));
}

/// The controls that serve every request keep the focus from one to the next;
/// those of a request take it with them.
#[test]
fn only_the_shared_controls_keep_the_focus_between_requests() {
    let dir = private_dir();
    let (mut rt, broker) = open(dir.path());
    for (key, stays) in [
        (NEXT.to_owned(), true),
        (ADD_REASON.to_owned(), true),
        (String::from("deny"), false),
        (String::from("grant"), false),
    ] {
        let (first, _reply) = broker.preview_approval(full("alpha"));
        let (second, _second_reply) = broker.preview_approval(bare("beta"));
        let (third, _third_reply) = broker.preview_approval(bare("gamma"));
        arm(&mut rt);
        let key = match key.as_str() {
            "deny" => deny_key(first),
            "grant" => Grant::Once.key(first, true),
            _ => key,
        };
        focus(&mut rt, &key);
        assert_eq!(rt.focused_key().as_deref(), Some(key.as_str()));
        broker.answer(first, Answer::Deny(String::new()));
        arm(&mut rt);
        assert_eq!(rt.state.ws.mcp_live.selected(), Some(second));
        let focused = rt.focused_key();
        assert_eq!(focused.as_deref(), stays.then_some(key.as_str()));
        for id in [second, third] {
            broker.answer(id, Answer::Deny(String::new()));
        }
        show(&mut rt);
        frames(&mut rt, 60);
    }
}
