//! The page of a server that isn't connected: this computer's files stay on the
//! left (the [desk](crate::files::desk)) and the server's state is on the other
//! side of the split, with Connect, its progress or its error.
//!
//! It is built with the keys of the connected page down to the left pane, so
//! that pane is the same element before, during and after a connection.

use rune::{Cx, El, ScrollSpec, Transition, Tx, col, el, row, text};
use vela_core::config::Server;

use crate::{
    App,
    components::{
        button::{Variant, icon_text_button},
        motion,
    },
    details,
    files::desk::DESK,
    icons::IconName,
    server_icons,
    theme::{Theme, type_},
    workspace::{Connection, Workspace},
};

/// Sides up to this wide have less room around the state.
const TIGHT: f32 = 300.;

pub fn view(ws: &Workspace, server: &Server, t: &Theme, cx: &mut Cx<App>) -> El {
    let width = details::page_width(ws, cx);
    let page = col().child(details::session_header(ws, server, None, width, t));
    // Until the next poll makes the desk.
    let Some(files) = ws.desk.as_deref() else {
        return page.child(
            el().key("session-content")
                .grow(1.)
                .w_full()
                .child(state(ws, server, false, t)),
        );
    };
    let still = ws.environment.get().reduced_motion;
    let ratio = ws.files_layout.settings.effective_ratio(files.width);
    let tight = files.width * (1. - ratio) < TIGHT;
    let view = crate::files::view::beside(
        files,
        Some(state(ws, server, tight, t)),
        &ws.files_layout,
        &ws.pickers(DESK),
        still,
        t,
    );
    let content = col()
        .key(details::content_key(files))
        .child_exit(Transition::none())
        .w_full()
        .grow(1.)
        .shrink()
        .min_h(0.)
        .child(details::body(Some(view), true, t))
        .children(crate::files::transfers::banner(&files.transfers, DESK, t));
    page.child(motion::fade_in(content, motion::FAST, true))
}

/// The server's side of the split: its name, as the pane it becomes has, and
/// what can be done about it. Another server's replaces it at once.
fn state(ws: &Workspace, server: &Server, tight: bool, t: &Theme) -> El {
    let mut bar = row()
        .h(39.)
        .w_full()
        .px(14.)
        .gap(6.)
        .items_center()
        .border_sides([0., 0., 1., 0.], t.border)
        .child(rune::icon(server_icons::glyph(server.icon.as_deref()), 16.).color(t.text))
        .child(
            text(server.display_name())
                .font(type_::BODY_MEDIUM)
                .color(t.text)
                .shrink()
                .truncate(),
        );
    let mut body = col()
        .key("server-state")
        .child_exit(Transition::none())
        .grow(1.)
        .shrink()
        .min_h(0.)
        .w_full()
        .padding(if tight { 12. } else { 20. })
        .gap(12.)
        .items_start()
        .scroll(ScrollSpec::default())
        .children(details::config_error(ws, t))
        .children(parts(ws, server, t));
    if t.glassy {
        bar = bar.fill(t.chrome(t.panel));
        body = body.fill(t.content(t.panel));
    }
    let side = col()
        .key(format!("server-side/{}", server.id))
        .role("region")
        .label(server.display_name())
        .w_full()
        .h_full()
        .child(bar)
        .child(body);
    details::arriving(ws, side)
}

/// Its parts have keys and go at once, so one that comes or goes above another
/// never leaves a fading copy where the other now is.
fn parts(ws: &Workspace, server: &Server, t: &Theme) -> Vec<El> {
    let id = &server.id;
    let part = |el| details::arriving(ws, el);
    let note = |key: &str, label: &str, color| {
        part(
            text(label)
                .key(key.to_owned())
                .font(type_::BODY)
                .color(color)
                .wrap(),
        )
    };
    let mut parts = Vec::new();
    if let Some(warning) = ws.warnings.get(id) {
        parts.push(part(motion::appear(
            text(warning.clone())
                .key("ssh-warning")
                .font(type_::BODY)
                .color(t.warning)
                .wrap()
                .w_full()
                .padding(12.)
                .radius(8.)
                .fill(t.warning_bg),
            -4.,
            t.still,
        )));
    }
    match ws.connections.get(id) {
        Some(connection @ Connection::Connecting { attempt, .. }) => {
            parts.push(part(details::spinner_row(
                "connecting-spinner",
                "Connecting…",
                t,
            )));
            if connection.can_cancel() {
                let server_id = id.clone();
                parts.push(part(motion::appear(
                    icon_text_button(
                        "cancel-connect",
                        IconName::Close,
                        "Cancel",
                        Variant::Secondary,
                        None,
                        t,
                    )
                    .key(format!("cancel-connect/{attempt}"))
                    .on_press(move |s: &mut App, tx: &mut Tx| s.ws.cancel_connect(&server_id, tx)),
                    4.,
                    t.still,
                )));
            }
        }
        Some(Connection::Disconnecting) => parts.push(part(details::spinner_row(
            "disconnecting-spinner",
            "Disconnecting…",
            t,
        ))),
        Some(Connection::Error(error)) => {
            parts.push(part(details::error_banner(ws, id, error, t)));
        }
        Some(Connection::Connected { .. }) => {}
        None if ws.client.is_some() => {
            parts.push(note("not-connected", "Not connected", t.secondary_text));
            parts.push(part(details::action(id, "Connect", t)));
        }
        None => parts.push(note(
            "client-error",
            "Couldn't start the SSH client.",
            t.danger,
        )),
    }
    parts
}
