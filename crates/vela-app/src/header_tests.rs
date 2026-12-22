//! The connected header while it changes, frame by frame: switching between
//! servers with different MCP labels and between Files and Terminal.

use rune::{ElementInfo, Runtime};

use crate::{
    App,
    components::session_switch::SessionView,
    mcp::{HEADER as MCP, live::AGENTS, tests::private_dir},
    security::Security,
    test_support::SftpServer,
    tests::{frames, runtime_sized, server, settle},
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
    for id in ids {
        let session = sftp.session.clone();
        rt.update(move |s: &mut App, _| {
            let files = s.ws.new_files(id, id, session.clone(), "/".into());
            s.ws.connections.insert(
                id.into(),
                Connection::Connected {
                    security: Security::of(&session),
                    session,
                    view: SessionView::Files,
                    terminals: Default::default(),
                    files,
                },
            );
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

const BUTTONS: [&str; 4] = [AGENTS, MCP, "edits", "disconnect"];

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
        let text = keyed(&elements, key).unwrap();
        let (left, right) = drawn(&elements, text);
        spans.push((key, left, right, text.rect[1]));
    }
    for key in BUTTONS {
        let Some(button) = keyed(&elements, key) else {
            continue;
        };
        let (left, right) = (button.rect[0], button.rect[0] + button.rect[2]);
        spans.push((key, left, right, button.rect[1]));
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
        // A narrow header gives the name and destination their own row.
        let same_row = (pair[0].3 - pair[1].3).abs() < 26.;
        assert!(
            !same_row || pair[0].2 <= pair[1].1 + 0.5,
            "{when}: {pair:?} overlap"
        );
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
    // The second width leaves the header no room for the whole label.
    for width in [1100., 760.] {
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
    for key in BUTTONS {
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
