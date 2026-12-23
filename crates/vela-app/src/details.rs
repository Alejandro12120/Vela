//! The content pane: the selected server before connecting (name, endpoint,
//! connecting spinner, error banner and actions) and the connected header, one
//! row with the server's name, its address, the key exchange, MCP access,
//! Agents, the switch between Files, Both and Terminal and the ⋯ menu, then the
//! files and the dock.

use rune::{Color, Cx, El, Transition, Tx, col, el, row, text};
use vela_core::{Error, config::Server};

use crate::{
    App,
    components::{
        button::{self, ButtonStyle, Variant, icon_text_button},
        motion,
        session_switch::{self, SessionView, session_switch},
    },
    dialogs::technical_text,
    icons::{IconName, icon, sized},
    security::{self, Security},
    theme::{Theme, type_},
    workspace::{Connection, Workspace},
};

/// The server's name in the header.
pub const GO_TO: &str = "header/go-to";
/// Icon, label gap, horizontal padding and borders of a header button.
pub const HEADER_BUTTON_CHROME: f32 = 16. + 6. + 8. + 2.;
const SIDEBAR_BUTTON: f32 = 24.;
const CHEVRON: f32 = 12.;
/// Between two parts of the header, and before the view switch.
const HEADER_GAP: f32 = 4.;
const SWITCH_GAP: f32 = 8.;
/// The room the header makes for the server's name before anything is cut from
/// it, and for its address before and after the other labels go.
const NAME_ROOM: f32 = 120.;
const ADDRESS_ROOM: f32 = 160.;
const ADDRESS_MIN: f32 = 96.;

/// The natural widths of what the connected header shows. The pairs are with
/// the label and without it.
#[derive(Clone, Copy)]
pub struct HeaderWidths {
    pub name: f32,
    pub address: f32,
    pub security: [f32; 2],
    pub mcp: Option<[f32; 2]>,
    pub agents: Option<[f32; 2]>,
    pub switch: [f32; 2],
}

/// What the connected header has room for in its single row. The name is what
/// says where a command runs, so it is the last to be cut.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SessionHeaderLayout {
    pub security_label: bool,
    pub switch_labels: bool,
    pub agents_label: bool,
    pub mcp_label: bool,
    /// How narrow the address may get; 0 leaves it out.
    pub address: f32,
    pub server_icon: bool,
    /// The most the name can take.
    pub name: f32,
}

impl SessionHeaderLayout {
    /// What gives way, in order: the labels whose icon says the same, part of
    /// the address, the MCP profile, the rest of the address, the server's icon.
    const STEPS: [fn(&mut Self); 7] = [
        |l| l.security_label = false,
        |l| l.switch_labels = false,
        |l| l.agents_label = false,
        |l| l.address = l.address.min(ADDRESS_MIN),
        |l| l.mcp_label = false,
        |l| l.address = 0.,
        |l| l.server_icon = false,
    ];

    pub fn new(pane_width: f32, widths: &HeaderWidths) -> Self {
        let mut layout = Self {
            security_label: true,
            switch_labels: true,
            agents_label: true,
            mcp_label: true,
            address: widths.address.min(ADDRESS_ROOM),
            server_icon: true,
            name: 0.,
        };
        let room = |layout: &Self| pane_width - layout.around_the_name(widths);
        for step in Self::STEPS {
            if room(&layout) >= widths.name.min(NAME_ROOM) {
                break;
            }
            step(&mut layout);
        }
        layout.name = room(&layout).max(0.);
        layout
    }

    /// The width of everything but the name's text.
    fn around_the_name(&self, widths: &HeaderWidths) -> f32 {
        let of = |[labelled, icon]: [f32; 2], label| if label { labelled } else { icon };
        let optional = |widths: Option<[f32; 2]>, label| {
            widths.map_or(0., |widths| HEADER_GAP + of(widths, label))
        };
        // The header's padding, the sidebar button, then the name's button
        // without its server icon, which ends in the chevron.
        16. + SIDEBAR_BUTTON
            + HEADER_GAP
            + (HEADER_BUTTON_CHROME - 16. - 6.)
            + 6.
            + CHEVRON
            + if self.server_icon { 16. + 6. } else { 0. }
            + HEADER_GAP
            + self.address
            + HEADER_GAP
            + of(widths.security, self.security_label)
            + optional(widths.mcp, self.mcp_label)
            + optional(widths.agents, self.agents_label)
            + SWITCH_GAP
            + of(widths.switch, self.switch_labels)
            + HEADER_GAP
            + button::HEADER_HEIGHT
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

/// The Agents button and the server's MCP button on a page before connecting.
fn mcp_actions(ws: &Workspace, id: &str, agents: Option<El>, t: &Theme) -> Option<El> {
    let status = ws.mcp_header_status(id);
    let access = ws
        .shows_mcp(&status)
        .then(|| crate::mcp::header_button(id, &status, true, t));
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
    let mut main = col()
        .key("main")
        .child_exit(Transition::none())
        .grow(1.)
        .shrink()
        .min_w(0.)
        .h_full();
    if !t.glassy {
        main = main.fill(t.panel);
    }
    // In the Terminal view the page is the header, and the dock has the rest.
    let whole = shows_files(ws);
    let still = ws.environment.get().reduced_motion || t.glassy;
    let place = if whole {
        motion::replace(key, page.w_full().h_full(), still)
            .grow(1.)
            .shrink()
            .min_h(0.)
    } else {
        let place = el().key(key).w_full();
        motion::fade_in(
            place.child(motion::fade_in(page.w_full(), 0., true)),
            motion::FAST,
            still,
        )
    };
    // The dock is about every server, so it stays as the page above changes.
    main.child(place)
        .children(crate::dock::view(ws, t).map(|dock| motion::fade_in(dock, 0., true)))
}

/// Whether the page has more than its header: all but the Terminal view.
fn shows_files(ws: &Workspace) -> bool {
    let session = ws.selected.as_ref().and_then(|id| ws.connections.get(id));
    !matches!(session, Some(Connection::Connected { view, .. }) if !view.shows_files())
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
    let agents = crate::mcp::live::agents_button(ws, true, t);
    let Some(server) = ws.selected_server() else {
        panel = panel.children(agents.map(El::self_start));
        if let Some(page) = crate::first_run::view(ws, t) {
            return panel.child(part(page));
        }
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
        .children(mcp_actions(ws, id, agents, t));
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

/// The server's icon and name, which open Go to.
fn name_button(server: &Server, address: &str, layout: &SessionHeaderLayout, t: &Theme) -> El {
    let name = server.display_name();
    let mut help = Vec::new();
    if label_width(name, 13.) > layout.name {
        help.push(name.to_owned());
    }
    if layout.address == 0. {
        help.push(address.to_owned());
    }
    help.push(format!("Go to · {}", crate::keys::shortcut("⌘K", "Ctrl+K")));
    let icon = layout.server_icon.then(|| {
        crate::server_icons::view(server.icon.as_deref(), 16.)
            .key("icon")
            .color(t.text)
    });
    let content = icon.into_iter().chain([
        text(name)
            .key("session-name")
            .font(type_::BODY_MEDIUM)
            .color(t.text)
            .shrink()
            .truncate()
            .a11y_hidden(),
        sized(IconName::ChevronsUpDown, CHEVRON)
            .key("chevron")
            .color(t.secondary_text),
    ]);
    button::header(GO_TO, Variant::Secondary, content, t)
        .fill(Color::TRANSPARENT)
        .shrink()
        .min_w(0.)
        .label(format!("{name}, Go to"))
        .help(help.join("\n"))
        .on_press(|s: &mut App, tx: &mut Tx| s.ws.open_palette(tx))
}

/// The connected server's header.
fn session_header(
    ws: &Workspace,
    server: &Server,
    security: &Security,
    view: SessionView,
    pane_width: f32,
    t: &Theme,
) -> El {
    let address = format!("{}@{}", server.user, server.host);
    let mcp = Some(ws.mcp_header_status(&server.id)).filter(|status| ws.shows_mcp(status));
    let layout = SessionHeaderLayout::new(
        pane_width,
        &HeaderWidths {
            name: label_width(server.display_name(), 13.),
            address: label_width(&address, 13.),
            security: security.widths(),
            mcp: mcp.as_ref().map(crate::mcp::header_widths),
            agents: crate::mcp::live::agents_widths(ws),
            switch: [false, true].map(session_switch::width),
        },
    );
    // Whatever the name leaves. It is cut at its own edge, which springs.
    let place = row()
        .key("session-address")
        .child_exit(Transition::none())
        .grow(1.)
        .w(0.)
        .min_w(layout.address)
        .children((layout.address > 0.).then(|| {
            text(address.clone())
                .key("session-destination")
                .font(type_::BODY)
                .color(t.secondary_text)
                .shrink()
                .truncate()
                .clip_rounded(0.)
                .help_when_truncated(address.clone())
        }));
    let mut header = row()
        .key("session-header")
        .w_full()
        .h(41.)
        .px(8.)
        .items_center()
        .gap(HEADER_GAP)
        .border_sides([0., 0., 1., 0.], t.border)
        .child_exit(Transition::none())
        .child(sidebar_button(ws, t))
        .child(name_button(server, &address, &layout, t))
        .child(place)
        .child(security::indicator(
            security,
            layout.security_label,
            t,
            |s: &mut App, hovered, _: &mut Tx| s.ws.security_hover = hovered,
        ))
        .children(
            mcp.map(|status| crate::mcp::header_button(&server.id, &status, layout.mcp_label, t)),
        )
        .children(crate::mcp::live::agents_button(ws, layout.agents_label, t))
        .child(
            session_switch(
                view,
                !layout.switch_labels,
                t,
                |s: &mut App, view, tx: &mut Tx| s.ws.switch_session_view(view, tx),
            )
            .ml(SWITCH_GAP - HEADER_GAP),
        )
        .child(crate::server_menu::header_button(ws, t));
    if t.glassy {
        header = header.fill(t.chrome(t.panel));
    }
    header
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
    let sidebar_width = if ws.sidebar_visible {
        crate::sidebar::WIDTH
    } else {
        0.
    };
    let pane_width = cx.window_width() - sidebar_width;
    let current = *view;
    let still = ws.environment.get().reduced_motion;
    let header = session_header(ws, server, security, current, pane_width, t);
    // What is under the header belongs to this server: another server's rows
    // and tabs replace it at once. The header stays, for its widths to spring
    // to the new names.
    let mut content = col()
        .key(format!("session-content/{}", server.id))
        .child_exit(Transition::none())
        .w_full();
    if current.shows_files() {
        let view = crate::files::view::view(
            files,
            &server.id,
            &ws.files_layout,
            &ws.pickers(&server.id),
            still,
            t,
        );
        content =
            content
                .grow(1.)
                .shrink()
                .min_h(0.)
                .child(body(view, still || !terminals.switched, t));
    }
    content = content.children(crate::files::transfers::banner(
        &files.transfers,
        &server.id,
        t,
    ));
    col()
        .child(header)
        .child(motion::fade_in(content, motion::FAST, true))
}

/// The files. After a switch from the terminal they fade in over the panel.
/// Frosted glass has no panel behind them: the bare backdrop would flash, so
/// there they are whole from the first frame.
fn body(mut view: El, still: bool, t: &Theme) -> El {
    if !t.glassy {
        view = view.fill(t.panel);
    }
    let place = el().key("session-body");
    motion::fade_in(place, 0., true)
        .grow(1.)
        .shrink()
        .min_h(0.)
        .min_w(0.)
        .w_full()
        .clip_rounded(0.)
        .child(motion::replace("files-view", view, still || t.glassy))
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTHS: HeaderWidths = HeaderWidths {
        name: 70.,
        address: 150.,
        security: [86., 32.],
        mcp: Some([190., 26.]),
        agents: Some([93., 45.]),
        switch: [212., 104.],
    };

    /// What the header has given up, in the order it does.
    fn given_up(layout: &SessionHeaderLayout) -> [bool; 7] {
        [
            !layout.security_label,
            !layout.switch_labels,
            !layout.agents_label,
            layout.address < ADDRESS_ROOM.min(WIDTHS.address),
            !layout.mcp_label,
            layout.address == 0.,
            !layout.server_icon,
        ]
    }

    #[test]
    fn a_narrower_header_gives_things_up_in_order_and_the_name_last() {
        let mut before = given_up(&SessionHeaderLayout::new(1100., &WIDTHS));
        assert_eq!(before, [false; 7]);
        for width in (240..1100).rev() {
            let layout = SessionHeaderLayout::new(width as f32, &WIDTHS);
            let now = given_up(&layout);
            // One thing at a time, never one before its turn.
            assert!(now.is_sorted_by(|a, b| a >= b), "{width}: {now:?}");
            let count = |list: [bool; 7]| list.into_iter().filter(|given| *given).count();
            assert!(count(now) - count(before) <= 1, "{width}: {now:?}");
            assert!(
                layout.name >= WIDTHS.name || now == [true; 7],
                "{width}: the name is cut while {now:?}"
            );
            before = now;
        }
        assert_eq!(before, [true; 7]);
    }

    /// The narrowest window with the sidebar shown, and everything there is.
    #[test]
    fn the_smallest_window_keeps_a_readable_name() {
        let pane = crate::MIN_WINDOW.0 - crate::sidebar::WIDTH;
        let long = HeaderWidths {
            name: 400.,
            ..WIDTHS
        };
        assert!(SessionHeaderLayout::new(pane, &long).name >= 60.);
        let quiet = HeaderWidths {
            agents: None,
            ..long
        };
        let layout = SessionHeaderLayout::new(pane, &quiet);
        assert!(layout.server_icon && layout.name >= 90., "{layout:?}");
    }

    #[test]
    fn a_hidden_mcp_button_takes_no_room() {
        let without = HeaderWidths {
            mcp: None,
            ..WIDTHS
        };
        let width = 700.;
        assert!(!SessionHeaderLayout::new(width, &WIDTHS).switch_labels);
        assert!(SessionHeaderLayout::new(width, &without).switch_labels);
    }
}
