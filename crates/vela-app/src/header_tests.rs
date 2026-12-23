//! The connected header while it changes, frame by frame: switching between
//! servers with different MCP labels and between Files and Terminal.

use rune::{ElementInfo, Key, Mods, Runtime};

use crate::{
    App,
    components::session_switch::SessionView,
    details::GO_TO,
    mcp::{HEADER as MCP, live::AGENTS, tests::private_dir},
    server_menu,
    test_support::{SftpServer, connected},
    tests::{frames, press, rect, right_click, runtime_sized, server, settle},
    workspace::Connection,
};

struct Header {
    rt: Runtime<App>,
    _sftp: SftpServer,
    _dir: tempfile::TempDir,
}

/// Four connected servers: `ask` and `read` with an MCP profile, `off` and
/// `other` without one.
fn header(width: f32) -> Option<Header> {
    let sftp = SftpServer::start()?;
    let dir = private_dir();
    std::fs::write(
        dir.path().join("mcp.toml"),
        r#"version = 2
enabled = true
[servers.ask]
availability = "connected_only"
profile_id = "supervised"
[servers.read]
availability = "connected_only"
profile_id = "readonly"
"#,
    )
    .unwrap();
    let ids = ["ask", "off", "read", "other"];
    let servers = ids.map(|id| server(id, id, false)).to_vec();
    let mut rt = runtime_sized(dir.path(), servers, width);
    settle(&mut rt, |app| app.ws.mcp.snapshot.is_some());
    // `off` and `other` show their "MCP: Off" too.
    rt.state.ws.settings.mcp_header = vela_core::settings::McpHeader::Always;
    for id in ids {
        let session = sftp.session.clone();
        rt.update(move |s: &mut App, _| {
            let files = s.ws.new_files(id, id, session.clone(), "/".into());
            let connection = connected(&session, SessionView::Files, files);
            s.ws.connections.insert(id.into(), connection);
        });
    }
    frames(&mut rt, 60);
    Some(Header {
        rt,
        _sftp: sftp,
        _dir: dir,
    })
}

/// Clicks a server's row. Rune animates what follows from input only.
fn select(rt: &mut Runtime<App>, id: &str) {
    let (x, y) = rt.find(&crate::sidebar::select_key(id)).unwrap();
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.);
}

const BUTTONS: [&str; 3] = [MCP, AGENTS, server_menu::BUTTON];

fn keyed<'a>(elements: &'a [ElementInfo], key: &str) -> Option<&'a ElementInfo> {
    elements
        .iter()
        .find(|e| e.key.as_deref() == Some(key) && !e.exiting && e.opacity > 0.)
}

/// The left and right ends of a text's glyphs, which are laid out at their
/// final width even while its box springs, as its clips leave them.
fn drawn(elements: &[ElementInfo], text: &ElementInfo) -> (f32, f32) {
    let left = text.rect[0];
    let mut right = left + text.text_size.map_or(text.rect[2], |size| size[0]);
    let mut at = Some(text);
    while let Some(e) = at {
        if e.clips {
            right = right.min(e.rect[0] + e.rect[2]);
        }
        at = e.parent.map(|parent| &elements[parent]);
    }
    (left, right)
}

/// Checks one frame: every label within its button, no two neighbours over
/// each other. Returns the MCP button's width.
#[track_caller]
fn check(rt: &Runtime<App>, when: &str) -> f32 {
    let elements = rt.elements();
    let mut spans = Vec::new();
    for key in ["session-name", "session-destination"] {
        let Some(text) = keyed(&elements, key) else {
            // Only the address goes, where there is no room for it.
            assert_eq!(key, "session-destination", "{when}");
            continue;
        };
        let (left, right) = drawn(&elements, text);
        spans.push((key, left, right));
    }
    for key in BUTTONS {
        let Some(button) = keyed(&elements, key) else {
            continue;
        };
        let (left, right) = (button.rect[0], button.rect[0] + button.rect[2]);
        spans.push((key, left, right));
        let inside = format!("{}/", button.path);
        let mut texts = 0;
        for text in elements.iter().filter(|e| e.path.starts_with(&inside)) {
            assert!(!text.exiting, "{when}: an old label stays in {key}");
            if let Some(label) = &text.text {
                let (from, to) = drawn(&elements, text);
                assert!(
                    from >= left - 0.5 && to <= right + 0.5,
                    "{when}: {label:?} at {from}..{to}, {key} at {left}..{right}"
                );
                texts += 1;
            }
        }
        assert!(texts <= 1, "{when}: {texts} labels in {key}");
    }
    for pair in spans.windows(2) {
        assert!(pair[0].2 <= pair[1].1 + 0.5, "{when}: {pair:?} overlap");
    }
    let mcp = keyed(&elements, MCP).unwrap();
    let icon = elements
        .iter()
        .find(|e| e.path.starts_with(&format!("{}/content/", mcp.path)) && e.text.is_none())
        .unwrap();
    let offset = icon.rect[0] - mcp.rect[0];
    assert!(
        (offset - 4.).abs() < 0.5,
        "{when}: the icon moved to {offset}"
    );
    mcp.rect[2]
}

/// Follows a change of server to its end; the width has to move, not jump.
fn follow(rt: &mut Runtime<App>, id: &str) {
    let from = check(rt, "before");
    select(rt, id);
    let widths: Vec<f32> = (0..45)
        .map(|frame| {
            let width = check(rt, &format!("to {id}, frame {frame}"));
            rt.frame(1. / 60.);
            width
        })
        .collect();
    let to = *widths.last().unwrap();
    let (low, high) = (from.min(to), from.max(to));
    assert!(high - low > 5., "{id}: the labels have different widths");
    assert!(
        widths.iter().any(|w| *w > low + 2. && *w < high - 2.),
        "{id}: {widths:?} doesn't animate"
    );
}

#[test]
fn the_mcp_label_stays_inside_its_button() {
    // The second width leaves the view switch no room for its labels.
    for width in [1100., 860.] {
        let Some(mut h) = header(width) else { return };
        for id in ["off", "read", "ask"] {
            follow(&mut h.rt, id);
        }
    }
}

#[test]
fn quick_changes_of_server_keep_every_label_inside() {
    let Some(mut h) = header(1100.) else { return };
    let rt = &mut h.rt;
    for round in 0..8 {
        let id = ["ask", "off", "read", "other"][round % 4];
        select(rt, id);
        for frame in 0..3 + round % 5 {
            check(rt, &format!("round {round}, {id}, frame {frame}"));
            rt.frame(1. / 60.);
        }
    }
    for frame in 0..40 {
        check(rt, &format!("settling, frame {frame}"));
        rt.frame(1. / 60.);
    }
}

/// The ring is 2 px wide, 1 px outside the button.
#[test]
fn nothing_cuts_the_focus_ring_of_a_header_button() {
    let Some(h) = header(1100.) else { return };
    let elements = h.rt.elements();
    for key in BUTTONS.into_iter().chain([GO_TO]) {
        let button = keyed(&elements, key);
        if button.is_none() && key == AGENTS {
            continue; // Shown once an agent connects.
        }
        let button = button.unwrap();
        assert!(!button.clips, "{key} cuts its own ring");
        let [x, y, w, h] = button.rect;
        let mut at = button.parent;
        while let Some(parent) = at.map(|at| &elements[at]) {
            let [px, py, pw, ph] = parent.rect;
            assert!(
                !parent.clips
                    || (px <= x - 3.
                        && py <= y - 3.
                        && px + pw >= x + w + 3.
                        && py + ph >= y + h + 3.),
                "{} cuts the ring of {key}",
                parent.path
            );
            at = parent.parent;
        }
    }
}

#[test]
fn reduce_motion_shows_the_new_label_at_once() {
    let Some(mut h) = header(1100.) else { return };
    let rt = &mut h.rt;
    rt.set_system_reduced_motion(true);
    frames(rt, 30);
    for id in ["off", "ask"] {
        select(rt, id);
        let first = check(rt, id);
        frames(rt, 60);
        assert_eq!(first, check(rt, id));
    }
}

/// Down to the smallest window, with the sidebar and without it.
#[test]
fn the_header_is_one_row_that_holds_everything_at_every_width() {
    for width in [1100., 860., 736., 640.] {
        let Some(mut h) = header(width) else { return };
        let rt = &mut h.rt;
        let long = "Staging frontend, Frankfurt region, blue";
        rt.state.ws.servers[0].name = long.into();
        for sidebar in [true, false] {
            rt.state.ws.sidebar_visible = sidebar;
            rt.update(|s, _| s.ws.select("ask"));
            frames(rt, 60);
            check(rt, &format!("{width}, sidebar {sidebar}"));
            let [left, top, w, height] = rect(rt, "session-header");
            assert_eq!([left + w, top, height], [width, 0., 41.]);
            let [x, _, w, _] = rect(rt, server_menu::BUTTON);
            assert!(x + w <= width - 7.5, "{width}: the header is too wide");
            let elements = rt.elements();
            let name = keyed(&elements, "session-name").unwrap();
            let (from, to) = drawn(&elements, name);
            assert!(to - from >= 90., "{width}, {sidebar}: {}", to - from);
        }
    }
}

#[test]
fn the_name_opens_go_to_and_gets_the_focus_back() {
    let Some(mut h) = header(736.) else { return };
    let rt = &mut h.rt;
    select(rt, "ask");
    rt.click(GO_TO);
    frames(rt, 30);
    assert!(rt.state.ws.palette.is_some());
    press(rt, Key::Escape, Mods::NONE);
    frames(rt, 30);
    assert!(rt.state.ws.palette.is_none());
    assert_eq!(rt.focused_key().as_deref(), Some(GO_TO));
}

#[test]
fn the_menu_works_from_the_keyboard_and_returns_to_its_button() {
    let Some(mut h) = header(640.) else { return };
    let rt = &mut h.rt;
    select(rt, "ask");
    frames(rt, 30);
    rt.click(server_menu::BUTTON);
    frames(rt, 30);
    let [x, y, w, height] = rect(rt, server_menu::KEY);
    let button = rect(rt, server_menu::BUTTON);
    assert!((x + w - button[0] - button[2]).abs() < 0.5);
    // The window may be as low as this.
    assert!(y >= 0. && y + height <= crate::MIN_WINDOW.1 - 8.);
    let item = |index| Some(server_menu::item_key(index));
    assert_eq!(rt.focused_key(), item(0));
    for (key, index) in [(Key::Down, 1), (Key::Up, 0), (Key::End, 7), (Key::Home, 0)] {
        press(rt, key, Mods::NONE);
        assert_eq!(rt.focused_key(), item(index));
    }
    press(rt, Key::Escape, Mods::NONE);
    frames(rt, 30);
    assert!(rt.state.ws.row_menu.is_none());
    assert_eq!(rt.focused_key().as_deref(), Some(server_menu::BUTTON));
    // The button closes it too.
    for open in [true, false] {
        rt.click(server_menu::BUTTON);
        frames(rt, 30);
        assert_eq!(rt.state.ws.row_menu.is_some(), open);
    }
}

#[test]
fn the_menu_disconnects_its_server_and_goes_when_the_connection_ends() {
    let Some(mut h) = header(1100.) else { return };
    let rt = &mut h.rt;
    select(rt, "ask");
    rt.click(server_menu::BUTTON);
    frames(rt, 30);
    let lost = vela_core::Error::Io(std::io::ErrorKind::BrokenPipe.into());
    let connections = &mut rt.state.ws.connections;
    connections.insert("ask".into(), Connection::Error(lost));
    let inbox = &rt.state.ws.inbox;
    inbox.push(crate::workspace::Event::Tick);
    frames(rt, 3);
    assert!(rt.state.ws.row_menu.is_none());

    select(rt, "off");
    rt.click(server_menu::BUTTON);
    frames(rt, 30);
    rt.click_by_role("menuitem", "Disconnect");
    settle(rt, |app| !app.ws.connections.contains_key("off"));
    assert!(rt.state.ws.connections.contains_key("read"));
}

/// A menu keeps its items when its server connects meanwhile. "Disconnect"
/// would come in, and a press on one item could reach another.
#[test]
fn an_open_menu_keeps_its_items_while_its_server_connects() {
    let Some(mut h) = header(1100.) else { return };
    let rt = &mut h.rt;
    let connection = rt.state.ws.connections.remove("off").unwrap();
    frames(rt, 3);
    right_click(rt, "off");
    frames(rt, 30);
    let before = rect(rt, server_menu::KEY);
    rt.state.ws.connections.insert("off".into(), connection);
    rt.state.ws.inbox.push(crate::workspace::Event::Tick);
    frames(rt, 3);
    assert_eq!(rect(rt, server_menu::KEY), before);
    assert!(rt.find_by_role("menuitem", "Disconnect").is_err());
}
