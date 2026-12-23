//! The content pane: the selected server before connecting (name, endpoint,
//! connecting spinner, error banner and actions) and the connected header with
//! the Files/Terminal switch, the key exchange indicator, Edits, the terminal
//! buttons and Disconnect, then the terminal tabs and the session body.

use rune::{Color, Cx, El, Transition, Tx, col, el, row, text};
use vela_core::{Error, config::Server};

use crate::{
    App,
    components::{
        button::{self, ButtonStyle, Variant, icon_button, icon_text_button},
        motion,
        session_switch::{SessionView, session_switch},
    },
    dialogs::technical_text,
    icons::{IconName, icon, sized},
    security::{self, Security},
    terminal::Terminals,
    theme::{Theme, type_},
    workspace::{Connection, Workspace},
};

/// Icon, label gap, horizontal padding and borders of a header button.
pub const HEADER_BUTTON_CHROME: f32 = 16. + 6. + 8. + 2.;
const ICON_BUTTON_WIDTH: f32 = button::HEADER_HEIGHT;
const EDITS_GROUP_ROOM: f32 = 4.;
const COMPACT_BELOW: f32 = 708.;
const MCP_LABEL_MAX: f32 = 160.;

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
    pub terminal_icon_only: bool,
    pub disconnect_icon_only: bool,
    /// How wide the MCP button's label may be.
    pub mcp_label_max: f32,
    /// The key exchange indicator drops its label before the name or
    /// destination would truncate.
    pub security_icon_only: bool,
    /// Width of the indicator as laid out.
    pub security_width: f32,
}

impl SessionHeaderLayout {
    /// `identity_width` is the room the identity asks for beside the actions.
    /// They give up their labels for it, and with the Agents button they move to
    /// a row of their own.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        pane_width: f32,
        identity_width: f32,
        security: SecurityWidths,
        agents: Option<f32>,
        mcp_label: Option<f32>,
        edits: f32,
        terminal: (Option<f32>, bool),
        disconnect: f32,
    ) -> Self {
        // Header padding.
        let available = pane_width - 16.;
        let mut actions = edits + disconnect;
        if let Some(label) = mcp_label {
            actions += 24. + HEADER_BUTTON_CHROME + label;
        }
        if let Some(agents) = agents {
            actions += agents + 4.;
        }
        let (terminal, show_new_terminal) = terminal;
        if let Some(terminal) = terminal {
            actions += terminal + 4.;
        }
        if show_new_terminal {
            actions += ICON_BUTTON_WIDTH + 4.;
        }
        let compact = pane_width < COMPACT_BELOW
            || (agents.is_some() && available < identity_width + 4. + actions);
        // On one row the actions leave the identity its room.
        let room = if compact {
            available
        } else {
            available - identity_width - 4.
        };
        let terminal_icon_only = actions > room && terminal.is_some();
        if terminal_icon_only {
            actions -= terminal.unwrap_or_default() - ICON_BUTTON_WIDTH;
        }
        let disconnect_icon_only = actions > room;
        if disconnect_icon_only {
            actions -= disconnect - ICON_BUTTON_WIDTH;
        }
        let mcp_label_max = if actions > room {
            (mcp_label.unwrap_or_default() - (actions - room)).max(0.)
        } else {
            MCP_LABEL_MAX
        };
        // Compact headers give the identity its own row.
        let identity_room = if compact {
            available
        } else {
            available - actions - 4.
        };
        let security_icon_only = identity_room < security.identity + 8. + security.widest;
        Self {
            compact,
            terminal_icon_only,
            disconnect_icon_only,
            mcp_label_max,
            security_icon_only,
            security_width: if security_icon_only {
                security::ICON_ONLY_WIDTH
            } else {
                security.label
            },
        }
    }
}

/// A header label's width in the UI font at medium weight, rounded up. It
/// decides which header variant to draw.
pub fn label_width(label: &str, size: f32) -> f32 {
    let line = label.split('\n').next().unwrap_or_default();
    let mut style = rune::TextStyle::new(size, 500.);
    style.family = rune::Family::Named(crate::fonts::UI);
    let width = rune::text::advance(line, style);
    if width > 0. {
        width.ceil()
    } else {
        (line.chars().count() as f32 * size * 0.56).ceil()
    }
}

fn sidebar_button(ws: &Workspace, t: &Theme) -> El {
    let label = if ws.sidebar_visible {
        "Hide Sidebar"
    } else {
        "Show Sidebar"
    };
    let toggle = row()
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
        .border(1., Color::TRANSPARENT);
    button::ghost(toggle, t)
        .child(icon(IconName::Sidebar).color(t.text))
        .on_press(|s: &mut App| s.ws.toggle_sidebar())
}

fn edits_button(ws: &Workspace, t: &Theme) -> El {
    let variant = if ws.edits_popover {
        Variant::Selected
    } else {
        Variant::Secondary
    };
    let count = ws
        .selected
        .as_ref()
        .and_then(|id| crate::files::edits::header_count(ws.edit_header_count(id), t));
    button::header(
        "edits",
        variant,
        button::header_label(IconName::Edits, "Edits", variant, t)
            .into_iter()
            .chain(count),
        t,
    )
    .label("Edits")
    .on_press(|s: &mut App| s.ws.edits_popover = !s.ws.edits_popover)
}

/// The Edits popover.
pub fn edits_popover(ws: &Workspace, t: &Theme) -> Option<El> {
    crate::files::edits::popover(ws, t)
}

/// The Agents button and the server's MCP button, while MCP is on.
fn mcp_actions(
    ws: &Workspace,
    id: &str,
    agents: Option<El>,
    label_max: f32,
    t: &Theme,
) -> Option<El> {
    let status = ws.mcp_header_status(id);
    let access = status
        .is_visible()
        .then(|| crate::mcp::header_button(id, &status, label_max, t));
    (agents.is_some() || access.is_some()).then(|| {
        row()
            .key("mcp-actions")
            .child_exit(Transition::none())
            .items_center()
            .gap(4.)
            .children(agents)
            .children(access)
    })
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
        .key(format!("{key}/row"))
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
        .child_exit(Transition::none())
        .w_full()
        .padding(12.)
        .radius(8.)
        .fill(t.danger_bg)
        .gap(8.)
        .child(
            row()
                .key("error-message")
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
            arriving(ws, row())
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
                .border(1., Color::TRANSPARENT)
                .ghost_button(t)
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
            banner = banner.child(arriving(ws, technical_text(stderr, t)).key("stderr-details"));
        }
    }
    let mut actions = row()
        .key("error-actions")
        .child_exit(Transition::none())
        .items_center()
        .gap(8.)
        .child(action(id, "Retry", t));
    if can_edit {
        let edit_id = id.to_owned();
        actions = actions.child(arriving(
            ws,
            icon_text_button(
                "edit-server",
                IconName::Pencil,
                "Edit Server",
                Variant::Secondary,
                None,
                t,
            )
            .on_press(move |s: &mut App, tx: &mut Tx| s.ws.open_form(Some(&edit_id), tx)),
        ));
    }
    col()
        .key("error")
        .w_full()
        .gap(12.)
        .items_start()
        .child(banner)
        .child(actions)
}

/// The panel behind the details, which also fills their part of the title bar.
pub fn background(ws: &Workspace, t: &Theme) -> Color {
    let connected = ws
        .selected
        .as_ref()
        .is_some_and(|id| matches!(ws.connections.get(id), Some(Connection::Connected { .. })));
    if t.glassy && !connected {
        t.chrome(t.background)
    } else {
        t.chrome(t.panel)
    }
}

/// The page of the selected server. The connected page and the one before
/// connecting have a key each, so a change between them drops the old page at
/// once. The new one fades in over the panel or, on glass, is whole from the
/// first frame, for the reasons given in [`body`].
pub fn view(ws: &Workspace, t: &Theme, cx: &mut Cx<App>) -> El {
    let (key, page) = match ws.selected_server() {
        Some(server)
            if matches!(
                ws.connections.get(&server.id),
                Some(Connection::Connected { .. })
            ) =>
        {
            ("page/session", connected(ws, server, t, cx))
        }
        _ => ("page/details", unconnected(ws, t)),
    };
    let mut main = el().key("main").grow(1.).shrink().min_w(0.).h_full();
    if !t.glassy {
        main = main.fill(t.panel);
    }
    main.child(motion::replace(
        key,
        page.w_full().h_full(),
        ws.environment.get().reduced_motion || t.glassy,
    ))
}

/// The server before connecting, or the hint while none is selected. Its parts
/// have keys and go at once, so one that comes or goes above another never
/// leaves a fading copy where the other now is.
/// A part of the page before connecting. It fades in, except under Reduce
/// Motion, where Rune would still fade it.
fn arriving(ws: &Workspace, el: El) -> El {
    if ws.environment.get().reduced_motion {
        motion::fade_in(el, 0., true)
    } else {
        el
    }
}

fn unconnected(ws: &Workspace, t: &Theme) -> El {
    let part = |el| arriving(ws, el);
    let mut panel = col().padding(24.).child_exit(Transition::none());
    if t.glassy {
        panel = panel.fill(t.chrome(t.background));
    }
    if !ws.sidebar_visible {
        panel = panel.child(sidebar_button(ws, t));
    }
    if let Some(error) = ws.config_error {
        panel = panel.child(
            text(error)
                .key("config-error")
                .font(type_::BODY)
                .color(t.danger)
                .wrap()
                .w_full()
                .padding(12.)
                .radius(8.)
                .fill(t.danger_bg),
        );
    }
    let agents = crate::mcp::live::agents_button(ws, t).map(|(button, _)| button);
    let Some(server) = ws.selected_server() else {
        panel = panel.children(agents.map(El::self_start));
        let hint = if ws.loading {
            "Loading servers…"
        } else if ws.servers.is_empty() {
            "Add a server to get started"
        } else {
            "Connect to a server to get started"
        };
        if ws.config_error.is_none() {
            panel = panel.child(part(
                el().key("details-hint")
                    .grow(1.)
                    .w_full()
                    .center()
                    .child(text(hint).font(type_::BODY).color(t.secondary_text)),
            ));
        }
        return panel;
    };
    let id = &server.id;
    let header = row()
        .key("details-header")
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
        .child(
            row()
                .items_center()
                .gap(12.)
                .child_exit(Transition::none())
                .children(mcp_actions(ws, id, agents, MCP_LABEL_MAX, t))
                .child(edits_button(ws, t)),
        );
    let mut details = col()
        .key("details")
        .child_exit(Transition::none())
        .w_full()
        .mt(8.)
        .gap(12.)
        .items_start()
        .child(header);
    if let Some(warning) = ws.warnings.get(id) {
        details = details.child(part(motion::appear(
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
    details = match ws.connections.get(id) {
        Some(connection @ Connection::Connecting { attempt, .. }) => {
            let mut state =
                details.child(part(spinner_row("connecting-spinner", "Connecting…", t)));
            if connection.can_cancel() {
                let server_id = id.clone();
                state = state.child(part(motion::appear(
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
            state
        }
        Some(Connection::Disconnecting) => details.child(part(spinner_row(
            "disconnecting-spinner",
            "Disconnecting…",
            t,
        ))),
        Some(Connection::Connected { .. }) => details,
        Some(Connection::Error(error)) => details.child(part(error_banner(ws, id, error, t))),
        None if ws.client.is_some() => details.child(part(action(id, "Connect", t))),
        None => details.child(part(
            text("Couldn't start the SSH client.")
                .key("client-error")
                .font(type_::BODY)
                .color(t.danger),
        )),
    };
    panel.child(part(details))
}

fn connected(ws: &Workspace, server: &Server, t: &Theme, cx: &mut Cx<App>) -> El {
    let Some(Connection::Connected {
        security,
        view,
        terminals,
        files,
        ..
    }) = ws.connections.get(&server.id)
    else {
        return el();
    };
    let terminal_label = (*view == SessionView::Terminal).then(|| {
        crate::external_terminal::action_label("Open", ws.terminals_shared.external.selected())
    });
    let show_new_terminal = *view == SessionView::Terminal && terminals.tabs.len() == 1;
    let sidebar_width = if ws.sidebar_visible {
        crate::sidebar::WIDTH
    } else {
        0.
    };
    let pane_width = cx.window_width() - sidebar_width;
    // The label drops before the name or destination truncates.
    let switch_width = cx.layout_size("session-switch").map_or(
        4. + 2.
            + 2. * (16. + 14. + 6. + 2.)
            + label_width("Files", 13.)
            + label_width("Terminal", 13.),
        |size| size[0],
    );
    // The width the session's identity needs: sidebar toggle, gaps, the view
    // switch, the name and `user@host` (at least its 80 px minimum).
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
    let edits_badge = match ws.edit_header_count(&server.id) {
        0 => 0.,
        count => 8. + 6. + label_width(&count.to_string(), 12.),
    };
    let mcp_status = ws.mcp_header_status(&server.id);
    let (agents, agents_width) = crate::mcp::live::agents_button(ws, t).unzip();
    let layout = SessionHeaderLayout::new(
        pane_width,
        // Room for up to 120 px of the name and of the destination, and for
        // the key exchange icon.
        24. + 16.
            + switch_width
            + label_width(server.display_name(), 13.).min(120.)
            + label_width(&destination, 13.).clamp(80., 120.)
            + 8.
            + security::ICON_ONLY_WIDTH,
        SecurityWidths {
            identity,
            widest,
            label: security::label_width(label_width(security.label(), 12.)),
        },
        agents_width,
        mcp_status
            .is_visible()
            .then(|| label_width(&mcp_status.button_label(), 13.).min(MCP_LABEL_MAX)),
        HEADER_BUTTON_CHROME + label_width("Edits", 13.) - 4. + edits_badge,
        (
            terminal_label
                .as_deref()
                .map(|label| HEADER_BUTTON_CHROME + label_width(label, 13.) - 4.),
            show_new_terminal,
        ),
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
            |s: &mut App, view, tx: &mut Tx| s.ws.switch_session_view(view, tx),
        ))
        .child(
            // Cut at its own edge, which springs to the new name's width.
            text(server.display_name())
                .key("session-name")
                .font(type_::BODY_MEDIUM)
                .color(t.text)
                .shrink()
                .truncate()
                .clip_rounded(0.),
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
                        .key("session-destination")
                        .min_w(80.)
                        .shrink()
                        .truncate()
                        .clip_rounded(0.),
                )
                .child(security::indicator(
                    security,
                    layout.security_icon_only,
                    t,
                    |s: &mut App, hovered, _: &mut Tx| s.ws.security_hover = hovered,
                )),
        );
    let id = server.id.clone();
    let disconnect = session_action_button(
        "disconnect",
        IconName::Unplug,
        "Disconnect",
        layout.disconnect_icon_only,
        t,
    )
    .on_press(move |s: &mut App| s.ws.disconnect(&id));
    let still = ws.environment.get().reduced_motion;
    // Its width springs as the terminal buttons come and go, in from the right
    // edge, which is cut so they never slide over Disconnect. The padding
    // leaves room for the buttons' focus rings and shadows.
    let mut edits_group = row()
        .key("edits-group")
        .items_center()
        .gap(4.)
        .padding(EDITS_GROUP_ROOM)
        .mx(-EDITS_GROUP_ROOM)
        .my(-EDITS_GROUP_ROOM)
        .clip_rounded(0.)
        .child(edits_button(ws, t));
    if let Some(label) = terminal_label {
        let mut group = row()
            .key("terminal-actions")
            .child_exit(Transition::none())
            .items_center()
            .gap(4.);
        if show_new_terminal {
            group = group.child(
                icon_button(
                    "new-terminal",
                    "New Terminal",
                    IconName::Plus,
                    Variant::Secondary,
                    t,
                )
                .help(format!(
                    "New Terminal · {}",
                    crate::keys::shortcut("⌘T", "Ctrl+⇧T")
                ))
                .size(ICON_BUTTON_WIDTH, ICON_BUTTON_WIDTH)
                .px(0.)
                .on_press(|s: &mut App, tx: &mut Tx| s.ws.new_terminal(tx)),
            );
        }
        group = group.child(
            session_action_button(
                "open-external-terminal",
                IconName::ExternalLink,
                &label,
                layout.terminal_icon_only,
                t,
            )
            .on_press(|s: &mut App| s.ws.open_in_external_terminal()),
        );
        if still {
            group = group.mount_whole().transition(Transition::none());
        }
        edits_group = edits_group.child(group);
    }
    let mut actions = row()
        .key("session-actions")
        .child_exit(Transition::none())
        .items_center()
        .gap(12.)
        .children(mcp_actions(ws, &server.id, agents, layout.mcp_label_max, t))
        .child(edits_group)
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
    // What is under the header belongs to this server: another server's rows
    // and tabs replace it at once. The header stays, for its widths to spring
    // to the new names.
    let mut content = col()
        .key(format!("session-content/{}", server.id))
        .child_exit(Transition::none())
        .grow(1.)
        .shrink()
        .min_h(0.)
        .w_full();
    if current == SessionView::Terminal {
        content = content.children(crate::terminal::tabs::strip(&server.id, terminals, t));
    }
    let files_view = || {
        crate::files::view::view(
            files,
            &server.id,
            &ws.files_layout,
            &ws.left_picker(&server.id),
            still,
            t,
        )
    };
    content = content
        .child(body(&server.id, current, terminals, files_view, still, t))
        .child(crate::files::edits::status(ws, &server.id, t))
        .child(crate::files::transfers::strip(
            &files.transfers,
            &server.id,
            files.width,
            t,
        ));
    col()
        .child(header)
        .child(motion::fade_in(content, motion::FAST, true))
}

/// A labelled header button that becomes a 26 px icon button with a tooltip
/// when the header runs out of room.
fn session_action_button(key: &str, name: IconName, label: &str, icon_only: bool, t: &Theme) -> El {
    let variant = Variant::Secondary;
    let content = button::header_label(name, label, variant, t);
    let shown = if icon_only { 1 } else { 2 };
    let button = button::header(key, variant, content.into_iter().take(shown), t).label(label);
    if icon_only {
        button.help(label)
    } else {
        button
    }
}

/// The Files or Terminal view. After a switch the old view goes at once and the
/// new one fades in over the panel. Frosted glass has no panel behind the view:
/// two views would show through each other and a lone one would let the bare
/// backdrop flash, so there the new view is whole from the first frame.
fn body(
    server: &str,
    current: SessionView,
    terminals: &Terminals,
    files_view: impl FnOnce() -> El,
    still: bool,
    t: &Theme,
) -> El {
    let (key, mut view) = match current {
        SessionView::Files => ("files-view", files_view()),
        SessionView::Terminal => (
            "terminal-view",
            row()
                .key("session-terminal")
                .w_full()
                .h_full()
                // One tab replaces another at once, as one view the other.
                .children(
                    terminals
                        .active()
                        .map(|pane| motion::fade_in(pane.view(server, t), motion::FAST, true)),
                ),
        ),
    };
    if !t.glassy {
        view = view.fill(t.panel);
    }
    el().key("session-body")
        .grow(1.)
        .shrink()
        .min_h(0.)
        .min_w(0.)
        .w_full()
        .clip_rounded(0.)
        .child(motion::replace(
            key,
            view,
            still || t.glassy || !terminals.switched,
        ))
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
        let layout = |pane_width| {
            SessionHeaderLayout::new(
                pane_width,
                380.,
                SECURITY,
                None,
                None,
                83.,
                (None, false),
                98.,
            )
        };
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
        let layout =
            SessionHeaderLayout::new(504., 380., SECURITY, None, None, 83., (None, false), 98.);
        assert!(layout.compact && !layout.disconnect_icon_only);
        let narrow =
            SessionHeaderLayout::new(150., 380., SECURITY, None, None, 83., (None, false), 98.);
        assert!(narrow.disconnect_icon_only);
    }

    #[test]
    fn compact_actions_reduce_labels_only_as_needed() {
        let layout = |pane_width, mcp_label| {
            SessionHeaderLayout::new(
                pane_width,
                380.,
                SECURITY,
                Some(130.),
                Some(mcp_label),
                83.,
                (Some(110.), true),
                98.,
            )
        };
        let ample = layout(700., MCP_LABEL_MAX);
        assert!(ample.compact);
        assert!(!ample.terminal_icon_only);
        assert!(!ample.disconnect_icon_only);

        let narrow = layout(550., 60.);
        assert!(narrow.terminal_icon_only);
        assert!(!narrow.disconnect_icon_only);
        assert_eq!(narrow.mcp_label_max, MCP_LABEL_MAX);

        let minimum = layout(408., MCP_LABEL_MAX);
        assert!(minimum.terminal_icon_only);
        assert!(minimum.disconnect_icon_only);
        assert_eq!(minimum.mcp_label_max, 33.);
    }

    #[test]
    fn hidden_mcp_button_reserves_no_width() {
        let layout = |mcp| {
            SessionHeaderLayout::new(
                550.,
                380.,
                SECURITY,
                Some(130.),
                mcp,
                83.,
                (Some(110.), true),
                98.,
            )
        };
        assert!(layout(Some(60.)).terminal_icon_only);
        assert!(!layout(None).terminal_icon_only);
        assert!(!layout(None).disconnect_icon_only);
    }
}
