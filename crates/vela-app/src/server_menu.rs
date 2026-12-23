//! The menu with everything a server can do. A right click on its row in the
//! sidebar and the ⋯ button of its header open the same one.

use rune::{Align, El, Key, Side, Tx, col};
use vela_core::config::Server;

use crate::{
    App,
    components::{
        button,
        dropdown::GAP,
        menu::{menu_item, separator},
        motion,
    },
    external_terminal,
    icons::{IconName, icon},
    keys::shortcut,
    theme::Theme,
    workspace::{Connection, Workspace},
};

pub const KEY: &str = "server-menu";
/// The ⋯ button in the header.
pub const BUTTON: &str = "server-actions";
const WIDTH: f32 = 224.;

/// The open menu of a server.
#[derive(Clone, Debug)]
pub struct ServerMenu {
    pub id: String,
    /// The right click, in window coordinates. `None` hangs from the ⋯ button.
    pub at: Option<(f32, f32)>,
    /// The connection when the menu opened. It may change while the menu is
    /// open, and an item that comes or goes then would leave another one, such
    /// as Delete, under a press on its neighbour.
    state: State,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Closed,
    /// Connecting or disconnecting.
    Busy,
    Open,
}

impl State {
    fn of(connection: Option<&Connection>) -> Self {
        match connection {
            Some(Connection::Connected { .. }) => Self::Open,
            Some(Connection::Connecting { .. } | Connection::Disconnecting) => Self::Busy,
            Some(Connection::Error(_)) | None => Self::Closed,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerAction {
    Connect,
    NewTerminal,
    OpenExternal,
    Mcp,
    Pin,
    Edit,
    Duplicate,
    Delete,
    Disconnect,
}

impl ServerAction {
    /// Whether it takes the focus from a rename that the menu kept open.
    pub fn takes_focus(self) -> bool {
        !matches!(self, Self::Pin | Self::OpenExternal | Self::Disconnect)
    }
}

struct Item {
    action: ServerAction,
    icon: IconName,
    label: String,
    shortcut: &'static str,
    enabled: bool,
}

impl Item {
    fn new(action: ServerAction, icon: IconName, label: impl Into<String>) -> Self {
        Self {
            action,
            icon,
            label: label.into(),
            shortcut: "",
            enabled: true,
        }
    }

    fn shortcut(mut self, shortcut: &'static str) -> Self {
        self.shortcut = shortcut;
        self
    }

    fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

/// The menu's groups, split by a line: the session, the saved server, Delete,
/// and Disconnect alone at the end.
fn groups(server: &Server, state: State, open_external: String) -> Vec<Vec<Item>> {
    use ServerAction as A;
    let idle = state != State::Busy;
    let mut session = if state == State::Open {
        vec![
            Item::new(A::NewTerminal, IconName::SquareTerminal, "New Terminal")
                .shortcut(shortcut("⌘T", "Ctrl+⇧T")),
            Item::new(A::OpenExternal, IconName::ExternalLink, open_external),
        ]
    } else {
        vec![Item::new(A::Connect, IconName::Plug, "Connect").enabled(idle)]
    };
    session.push(Item::new(A::Mcp, IconName::Shield, "MCP Access…"));
    let (pin, label) = if server.pinned {
        (IconName::PinOff, "Unpin")
    } else {
        (IconName::Pin, "Pin")
    };
    let mut groups = vec![
        session,
        vec![
            Item::new(A::Pin, pin, label),
            Item::new(A::Edit, IconName::Pencil, "Edit Server…").enabled(idle),
            Item::new(A::Duplicate, IconName::Copy, "Duplicate…"),
        ],
        vec![Item::new(A::Delete, IconName::Trash, "Delete…").enabled(idle)],
    ];
    if state == State::Open {
        groups.push(vec![Item::new(
            A::Disconnect,
            IconName::Unplug,
            "Disconnect",
        )]);
    }
    groups
}

pub fn item_key(index: usize) -> String {
    format!("{KEY}/{index}")
}

impl Workspace {
    /// Opens a server's menu at `at`, or under the ⋯ button.
    pub fn show_server_menu(&mut self, id: &str, at: Option<(f32, f32)>, tx: &mut Tx) {
        let state = State::of(self.connections.get(id));
        self.row_menu = Some(ServerMenu {
            id: id.to_owned(),
            at,
            state,
        });
        // While the server is busy the first item is dimmed.
        let first = usize::from(state == State::Busy);
        tx.focus_when_shown(item_key(first), false);
    }

    /// The ⋯ button of the selected server's header.
    fn open_header_menu(&mut self, tx: &mut Tx) {
        if self.dialog.is_none()
            && let Some(id) = self.selected.clone()
        {
            self.security_hover = false;
            self.show_server_menu(&id, None, tx);
        }
    }

    /// `VELA_DEV_SERVER_MENU=1`.
    pub fn dev_open_header_menu(&mut self, tx: &mut Tx) {
        if crate::dev::server_menu() {
            self.open_header_menu(tx);
        }
    }

    /// The page changes when its server's connection starts or ends, and the
    /// menu of its ⋯ button goes with it. Returns whether it did.
    pub fn close_orphan_menu(&mut self) -> bool {
        let orphan = self.row_menu.as_ref().is_some_and(|menu| {
            menu.at.is_none()
                && (self.selected.as_ref() != Some(&menu.id)
                    || State::of(self.connections.get(&menu.id)) != menu.state)
        });
        if orphan {
            self.row_menu = None;
        }
        orphan
    }

    /// A new terminal tab on a server, whose page then shows it.
    pub fn new_terminal_on(&mut self, id: &str, tx: &mut Tx) {
        self.select(id);
        self.new_terminal(tx);
    }
}

/// The ⋯ button.
pub fn header_button(ws: &Workspace, t: &Theme) -> El {
    let open = ws.row_menu.as_ref().is_some_and(|menu| menu.at.is_none());
    let button = button::shell(BUTTON, button::Variant::Secondary, t)
        .size(button::HEADER_HEIGHT, button::HEADER_HEIGHT)
        .px(0.)
        .fill(rune::Color::TRANSPARENT)
        .label("Server Actions")
        .help("Server Actions")
        .child(icon(IconName::Ellipsis).color(t.text))
        .on_press(|s: &mut App, tx: &mut Tx| s.ws.open_header_menu(tx));
    if open {
        button::raised(button, t)
    } else {
        button
    }
}

/// The open menu.
pub fn view(ws: &Workspace, t: &Theme) -> Option<El> {
    let menu = ws.row_menu.as_ref()?;
    let server = ws.servers.iter().find(|server| server.id == menu.id)?;
    let external = ws.terminals_shared.external.selected();
    let mut rows = Vec::new();
    let mut index = 0;
    for group in groups(
        server,
        menu.state,
        external_terminal::action_label("Open", external),
    ) {
        if index > 0 {
            rows.push(separator(t).key(format!("{KEY}/line/{index}")).mx(4.));
        }
        for item in group {
            let row = menu_item(
                item_key(index),
                item.icon,
                &item.label,
                item.shortcut,
                item.enabled,
                item.action == ServerAction::Delete,
                t,
            );
            let action = item.action;
            rows.push(if item.enabled {
                row.on_press(move |s: &mut App, tx: &mut Tx| s.ws.row_menu_action(action, tx))
            } else {
                row
            });
            index += 1;
        }
    }
    let last = index - 1;
    let panel = col().key(KEY).role("menu").label("Server");
    // Towards what opened it, so that no item is under the pointer at first.
    let (panel, rise) = match menu.at {
        Some((x, y)) => (
            panel.anchored_rect([x, y, 0., 0.], Side::Bottom, Align::Start, 0.),
            4.,
        ),
        None => (panel.anchored(BUTTON, Side::Bottom, Align::End, GAP), -4.),
    };
    Some(motion::pop(
        panel
            .w(WIDTH)
            .padding(4.)
            .radius(8.)
            .border(1., t.border)
            .fill(t.raised)
            .shadow(4., 16., t.overlay)
            .modal(true, |s: &mut App| s.ws.dismiss_row_menu())
            // Scrolling the list away from the menu closes it.
            .modal_wheel_outside(true)
            .on_key(move |_: &mut App, event, tx: &mut Tx| {
                match event.key {
                    Key::Down => tx.focus_next_in(KEY, true),
                    Key::Up => tx.focus_previous_in(KEY, true),
                    Key::Home => tx.focus(item_key(0), true),
                    Key::End => tx.focus(item_key(last), true),
                    _ => return false,
                }
                true
            })
            .children(rows),
        rise,
        t.still,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The groups as labels; a disabled one in brackets.
    fn shown(pinned: bool, state: State) -> Vec<Vec<String>> {
        let server = crate::tests::server("a", "Alpha", pinned);
        groups(&server, state, "Open in Kitty".into())
            .into_iter()
            .map(|group| {
                let label = |item: Item| match item.enabled {
                    true => item.label,
                    false => format!("[{}]", item.label),
                };
                group.into_iter().map(label).collect()
            })
            .collect()
    }

    #[test]
    fn a_connected_server_has_its_session_first_and_disconnect_last() {
        assert_eq!(
            shown(true, State::Open),
            [
                &["New Terminal", "Open in Kitty", "MCP Access…"][..],
                &["Unpin", "Edit Server…", "Duplicate…"],
                &["Delete…"],
                &["Disconnect"],
            ]
        );
        assert_eq!(
            shown(false, State::Closed),
            [
                &["Connect", "MCP Access…"][..],
                &["Pin", "Edit Server…", "Duplicate…"],
                &["Delete…"],
            ]
        );
        assert_eq!(
            shown(false, State::Busy),
            [
                &["[Connect]", "MCP Access…"][..],
                &["Pin", "[Edit Server…]", "Duplicate…"],
                &["[Delete…]"],
            ]
        );
    }
}
