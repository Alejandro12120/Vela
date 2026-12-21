//! The content pane, as GPUI's `Workspace::content` and `Panes::render`: the
//! selected server before connecting (name, endpoint, connecting spinner,
//! error banner and actions) and the connected header with the Files/Terminal
//! switch, the key exchange indicator, Edits and Disconnect. The Files and
//! Terminal areas stay empty until F2 and F3.

use rune::{Align, Color, Cx, El, Side, Tx, col, el, row, text};
use vela_core::{Error, config::Server};

use crate::{
    App,
    components::{
        button::{Variant, icon_button, icon_text_button},
        motion,
        session_switch::{SessionView, session_switch},
    },
    dialogs::technical_text,
    icons::{IconName, icon, sized},
    security::{self, Security},
    theme::{Theme, type_},
    workspace::{Connection, Workspace},
};

/// Icon, label gap, horizontal padding and borders of a header button.
pub const HEADER_BUTTON_CHROME: f32 = 16. + 6. + 8. + 2.;
const ICON_BUTTON_WIDTH: f32 = 26.;
const COMPACT_BELOW: f32 = 708.;

/// Widths that decide whether the key exchange indicator keeps its label.
#[derive(Clone, Copy)]
pub struct SecurityWidths {
    /// Sidebar toggle, view switch, name and destination at their natural width.
    pub identity: f32,
    /// The longest state label, so every server drops its label at the same
    /// window width.
    pub widest: f32,
    /// This state's labelled width.
    pub label: f32,
}

pub struct SessionHeaderLayout {
    pub compact: bool,
    pub disconnect_icon_only: bool,
    /// The key exchange indicator drops its label before the name or
    /// destination would truncate.
    pub security_icon_only: bool,
    /// Width of the indicator as laid out.
    pub security_width: f32,
}

impl SessionHeaderLayout {
    /// GPUI's layout for the controls F1 has: Edits and Disconnect. The MCP
    /// group, Agents and terminal buttons arrive with their phases.
    pub fn new(pane_width: f32, security: SecurityWidths, edits: f32, disconnect: f32) -> Self {
        // Header padding.
        let available = pane_width - 16.;
        let mut actions = edits + disconnect;
        let compact = pane_width < COMPACT_BELOW;
        let disconnect_icon_only = compact && actions > available;
        if disconnect_icon_only {
            actions -= disconnect - ICON_BUTTON_WIDTH;
        }
        // Compact headers give the identity its own row.
        let identity_room = if compact {
            available
        } else {
            available - actions - 4.
        };
        let security_icon_only = identity_room < security.identity + 8. + security.widest;
        Self {
            compact,
            disconnect_icon_only,
            security_icon_only,
            security_width: if security_icon_only {
                security::ICON_ONLY_WIDTH
            } else {
                security.label
            },
        }
    }
}

/// An estimate of a 13 px or 12 px label's width in the UI font, for the
/// header breakpoints. Rune measures what is drawn; these only decide which
/// variant to draw.
pub fn label_width(label: &str, size: f32) -> f32 {
    (label.chars().count() as f32 * size * 0.56).ceil()
}

fn sidebar_button(ws: &Workspace, t: &Theme) -> El {
    let label = if ws.sidebar_visible {
        "Hide Sidebar"
    } else {
        "Show Sidebar"
    };
    row()
        .key("toggle-sidebar")
        .role("button")
        .label(label)
        .focusable(true)
        .help(format!(
            "{label} · {}",
            crate::keys::shortcut("⌘S", "Ctrl+S")
        ))
        .size(24., 28.)
        .items_center()
        .justify_center()
        .radius(6.)
        .border(1., Color::TRANSPARENT)
        .hover_fill(t.hover)
        .focus_border(t.accent)
        .no_focus_ring()
        .child(icon(IconName::Sidebar).color(t.text))
        .on_press(|s: &mut App| s.ws.toggle_sidebar())
}

fn edits_button(ws: &Workspace, t: &Theme) -> El {
    icon_text_button(
        "edits",
        IconName::Edits,
        "Edits",
        if ws.edits_popover {
            Variant::Selected
        } else {
            Variant::Secondary
        },
        None,
        t,
    )
    .h(26.)
    .px(4.)
    .on_press(|s: &mut App| s.ws.edits_popover = !s.ws.edits_popover)
}

/// The Edits popover. Remote edits arrive in F3, so it shows its empty state.
pub fn edits_popover(ws: &Workspace, t: &Theme) -> Option<El> {
    if !ws.edits_popover || ws.dialog.is_some() {
        return None;
    }
    Some(motion::appear(
        col()
            .key("edit-popover")
            .anchored("edits", Side::Bottom, Align::End, 4.)
            .modal_tx(true, |s: &mut App, _: &mut Tx| s.ws.edits_popover = false)
            .w(380.)
            .radius(8.)
            .fill(t.raised)
            .border(1., t.border)
            .shadow(4., 16., t.overlay)
            .child(
                text("No files being edited")
                    .font(type_::BODY)
                    .color(t.secondary_text)
                    .padding(12.),
            ),
        3.,
    ))
}

fn action(id: &str, label: &'static str, t: &Theme) -> El {
    let id = id.to_owned();
    icon_text_button(
        "connect",
        if label == "Retry" {
            IconName::RotateCcw
        } else {
            IconName::Plug
        },
        label,
        Variant::Primary,
        None,
        t,
    )
    .on_press(move |s: &mut App, tx: &mut Tx| s.ws.connect(&id, tx))
}

fn spinner_row(key: &'static str, label: &str, t: &Theme) -> El {
    row()
        .items_center()
        .gap(8.)
        .child(motion::spin(icon(IconName::Spinner).color(t.secondary_text)).key(key))
        .child(
            text(label.to_owned())
                .font(type_::BODY)
                .color(t.secondary_text),
        )
}

pub fn error_message(error: &Error) -> (&'static str, Option<&str>, bool, bool) {
    match error {
        Error::AuthFailed { .. } => ("Authentication failed", None, false, true),
        Error::HostKeyChanged { .. } => (
            "The server's key changed. The connection was blocked.",
            None,
            true,
            true,
        ),
        Error::HostKeyRejected { .. } => ("The server's key wasn't accepted.", None, false, true),
        Error::Io(_) => (
            "Couldn't establish or maintain the SSH connection.",
            None,
            false,
            false,
        ),
        Error::Sftp(_) => (
            "Couldn't open the SFTP session or read the remote folder.",
            None,
            false,
            false,
        ),
        Error::ConnectFailed { stderr, .. } => (
            "Couldn't connect to the server.",
            Some(stderr.as_str()),
            false,
            false,
        ),
        Error::SizeLimit(_) => ("The transfer limit was exceeded.", None, false, false),
        Error::Cancelled => ("The connection was canceled.", None, false, false),
    }
}

fn error_banner(ws: &Workspace, id: &str, error: &Error, t: &Theme) -> El {
    let (message, extra, changed, can_edit) = error_message(error);
    let mut banner = col()
        .key("error-banner")
        .w_full()
        .padding(12.)
        .radius(8.)
        .fill(t.danger_bg)
        .gap(8.)
        .child(
            row()
                .items_start()
                .gap(8.)
                .child(sized(IconName::Error, 15.).color(t.danger).mt(1.5))
                .child(
                    text(message)
                        .font(if changed {
                            rune::TextStyle::new(13., 600.).lh(type_::LINE)
                        } else {
                            type_::BODY
                        })
                        .color(t.danger)
                        .grow(1.)
                        .shrink()
                        .wrap(),
                ),
        );
    if let Some(stderr) = extra {
        let show = ws.show_stderr;
        let label = if show {
            "Hide SSH Details"
        } else {
            "Show SSH Details"
        };
        banner = banner.child(
            row()
                .key("stderr")
                .role("button")
                .label(label)
                .checked(show)
                .focusable(true)
                .self_start()
                .items_center()
                .gap(4.)
                .px(4.)
                .py(2.)
                .radius(4.)
                .border(1., t.danger_bg)
                .hover_fill(t.hover)
                .focus_border(t.accent)
                .no_focus_ring()
                .child(
                    sized(
                        if show {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        },
                        13.,
                    )
                    .color(t.danger),
                )
                .child(text(label).font(type_::META).color(t.danger).a11y_hidden())
                .on_press(|s: &mut App| s.ws.show_stderr = !s.ws.show_stderr),
        );
        if show {
            banner = banner.child(technical_text(stderr, t));
        }
    }
    let mut actions = row().items_center().gap(8.).child(action(id, "Retry", t));
    if can_edit {
        let edit_id = id.to_owned();
        actions = actions.child(
            icon_text_button(
                "edit-server",
                IconName::Pencil,
                "Edit Server",
                Variant::Secondary,
                None,
                t,
            )
            .on_press(move |s: &mut App, tx: &mut Tx| s.ws.open_form(Some(&edit_id), tx)),
        );
    }
    col()
        .w_full()
        .gap(12.)
        .items_start()
        .child(banner)
        .child(actions)
}

pub fn view(ws: &Workspace, t: &Theme, cx: &mut Cx<App>) -> El {
    if let Some(server) = ws.selected_server()
        && let Some(Connection::Connected { .. }) = ws.connections.get(&server.id)
    {
        return connected(ws, server, t, cx);
    }
    let mut panel = col()
        .key("main")
        .grow(1.)
        .shrink()
        .min_w(0.)
        .h_full()
        .padding(24.)
        .fill(if t.glassy {
            t.chrome(t.background)
        } else {
            t.panel
        });
    if !ws.sidebar_visible {
        panel = panel.child(sidebar_button(ws, t));
    }
    if let Some(error) = ws.config_error {
        panel = panel.child(
            text(error)
                .font(type_::BODY)
                .color(t.danger)
                .wrap()
                .w_full()
                .padding(12.)
                .radius(8.)
                .fill(t.danger_bg),
        );
    }
    let Some(server) = ws.selected_server() else {
        let hint = if ws.loading {
            "Loading servers…"
        } else {
            "Connect to a server to get started"
        };
        if ws.config_error.is_none() {
            panel = panel.child(
                el().grow(1.)
                    .w_full()
                    .center()
                    .child(text(hint).font(type_::BODY).color(t.secondary_text)),
            );
        }
        return panel;
    };
    let id = &server.id;
    let header = row()
        .w_full()
        .items_start()
        .justify_between()
        .gap(12.)
        .child(
            col()
                .grow(1.)
                .shrink()
                .min_w(0.)
                .child(
                    text(server.display_name())
                        .font(type_::HEADING)
                        .color(t.text)
                        .truncate(),
                )
                .child(
                    text(format!("{}@{}", server.user, server.host))
                        .font(type_::BODY)
                        .color(t.secondary_text)
                        .truncate(),
                ),
        )
        .child(row().items_center().gap(12.).child(edits_button(ws, t)));
    let mut details = col()
        .key("details")
        .w_full()
        .mt(8.)
        .gap(12.)
        .items_start()
        .child(header);
    if let Some(warning) = ws.warnings.get(id) {
        details = details.child(motion::appear(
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
        ));
    }
    details = match ws.connections.get(id) {
        Some(connection @ Connection::Connecting { attempt, .. }) => {
            let mut state = details.child(spinner_row("connecting-spinner", "Connecting…", t));
            if connection.can_cancel() {
                let server_id = id.clone();
                state = state.child(motion::appear(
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
                ));
            }
            state
        }
        Some(Connection::Disconnecting) => {
            details.child(spinner_row("disconnecting-spinner", "Disconnecting…", t))
        }
        Some(Connection::Connected { .. }) => details,
        Some(Connection::Error(error)) => details.child(error_banner(ws, id, error, t)),
        None if ws.client.is_some() => details.child(action(id, "Connect", t)),
        None => details.child(
            text("Couldn't start the SSH client.")
                .font(type_::BODY)
                .color(t.danger),
        ),
    };
    panel.child(details)
}

fn connected(ws: &Workspace, server: &Server, t: &Theme, cx: &mut Cx<App>) -> El {
    let Some(Connection::Connected { security, view, .. }) = ws.connections.get(&server.id) else {
        return el();
    };
    let sidebar_width = if ws.sidebar_visible {
        crate::sidebar::WIDTH
    } else {
        0.
    };
    let pane_width = cx.window_width() - sidebar_width;
    let switch_width = cx.layout_size("session-switch").map_or(
        4. + 2.
            + 2. * (16. + 14. + 6. + 2.)
            + label_width("Files", 13.)
            + label_width("Terminal", 13.),
        |size| size[0],
    );
    // GPUI's `session_identity_content_width`: sidebar toggle, gaps, the
    // view switch, the name and `user@host` (at least its 80 px minimum).
    let destination = format!("{}@{}", server.user, server.host);
    let identity = 24.
        + 16.
        + switch_width
        + label_width(server.display_name(), 13.)
        + label_width(&destination, 13.).max(80.);
    let widest = [
        Security::PostQuantum(Default::default()),
        Security::Classical(Default::default()),
        Security::Unknown,
    ]
    .iter()
    .map(|security| security::label_width(label_width(security.label(), 12.)))
    .fold(0., f32::max);
    let layout = SessionHeaderLayout::new(
        pane_width,
        SecurityWidths {
            identity,
            widest,
            label: security::label_width(label_width(security.label(), 12.)),
        },
        HEADER_BUTTON_CHROME + label_width("Edits", 13.) - 4.,
        HEADER_BUTTON_CHROME + label_width("Disconnect", 13.) - 4.,
    );
    let current = *view;
    let identity_row = row()
        .key("session-identity")
        .grow(1.)
        .shrink()
        .min_w(0.)
        .h(40.)
        .items_center()
        .gap(4.)
        .child(sidebar_button(ws, t))
        .child(session_switch(
            current,
            t,
            |s: &mut App, view, _: &mut Tx| s.ws.switch_view(view),
        ))
        .child(
            text(server.display_name())
                .font(type_::BODY_MEDIUM)
                .color(t.text)
                .shrink()
                .truncate(),
        )
        .child(
            row()
                .grow(1.)
                .shrink()
                .min_w(80. + 8. + layout.security_width)
                .items_center()
                .gap(8.)
                .child(
                    text(format!("{}@{}", server.user, server.host))
                        .font(type_::BODY)
                        .color(t.secondary_text)
                        .min_w(80.)
                        .shrink()
                        .truncate(),
                )
                .child(security::indicator(
                    security,
                    layout.security_icon_only,
                    t,
                    |s: &mut App, hovered, _: &mut Tx| s.ws.security_hover = hovered,
                )),
        );
    let id = server.id.clone();
    let disconnect = if layout.disconnect_icon_only {
        icon_button(
            "disconnect",
            "Disconnect",
            IconName::Unplug,
            Variant::Secondary,
            t,
        )
        .w(ICON_BUTTON_WIDTH)
        .px(0.)
        .help("Disconnect")
    } else {
        icon_text_button(
            "disconnect",
            IconName::Unplug,
            "Disconnect",
            Variant::Secondary,
            None,
            t,
        )
        .px(4.)
    }
    .h(ICON_BUTTON_WIDTH)
    .on_press(move |s: &mut App| s.ws.disconnect(&id));
    let mut actions = row()
        .key("session-actions")
        .items_center()
        .gap(12.)
        .child(row().items_center().gap(4.).child(edits_button(ws, t)))
        .child(disconnect);
    if layout.compact {
        actions = actions.justify_end().pb(8.);
    }
    let mut header = if layout.compact { col() } else { row().gap(4.) }
        .key("session-header")
        .w_full()
        .px(8.)
        .border_sides([0., 0., 1., 0.], t.border)
        .child(identity_row)
        .child(actions);
    if t.glassy {
        header = header.fill(t.chrome(t.panel));
    }
    let _ = current == SessionView::Files;
    let mut session = col()
        .key("main")
        .grow(1.)
        .shrink()
        .min_w(0.)
        .h_full()
        .child(header)
        .child(el().key("session-body").grow(1.).w_full());
    if !t.glassy {
        session = session.fill(t.panel);
    }
    session
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECURITY: SecurityWidths = SecurityWidths {
        identity: 330.,
        widest: 102.,
        label: 90.,
    };

    #[test]
    fn security_label_drops_before_the_identity_truncates() {
        let layout = |pane_width| SessionHeaderLayout::new(pane_width, SECURITY, 83., 98.);
        // Wide: the label fits beside the actions.
        let wide = layout(1048.);
        assert!(!wide.compact && !wide.security_icon_only);
        assert_eq!(wide.security_width, 90.);
        // Compact rows give the identity the full width: 504 - 16 >= 440.
        let compact = layout(504.);
        assert!(compact.compact && !compact.security_icon_only);
        // Too narrow for the widest label, even if this one would fit.
        let narrow = layout(450.);
        assert!(narrow.security_icon_only);
        assert_eq!(narrow.security_width, security::ICON_ONLY_WIDTH);
        // Beside the actions: room left after Edits and Disconnect.
        assert!(!layout(708.).security_icon_only);
    }

    #[test]
    fn disconnect_keeps_its_label_while_it_fits() {
        let layout = SessionHeaderLayout::new(504., SECURITY, 83., 98.);
        assert!(layout.compact && !layout.disconnect_icon_only);
        let narrow = SessionHeaderLayout::new(150., SECURITY, 83., 98.);
        assert!(narrow.disconnect_icon_only);
    }
}
