//! Where each pane is from, chosen beside its path. The left pane shows this
//! computer or any other saved server. The right pane is the selected server,
//! so choosing another open one there selects it.

use rune::{El, Icon, Tx, row, text};
use vela_core::config::Server;

use super::{
    Pane,
    view::{WIDE, menu_key},
};
use crate::{
    App,
    components::{button, dropdown, motion, session_switch::SessionView},
    icons::{IconName, sized, svg},
    keys::shortcut,
    server_icons,
    theme::{Theme, type_},
    workspace::{Connection, Workspace},
};

/// Under this pane width the source keeps only its icon and Copy loses its key.
const NAMED: f32 = 240.;

pub struct Choice {
    /// None for this computer.
    pub server: Option<String>,
    icon: &'static Icon,
    name: String,
    address: Option<String>,
}

impl Choice {
    pub fn local() -> Self {
        Self {
            server: None,
            icon: &svg::LAPTOP,
            name: "Local".to_owned(),
            address: None,
        }
    }

    pub fn server(server: &Server) -> Self {
        Self {
            server: Some(server.id.clone()),
            icon: server_icons::glyph(server.icon.as_deref()),
            name: server.display_name().to_owned(),
            address: Some(format!("{}@{}", server.user, server.host)),
        }
    }
}

/// A pane's source as its path row shows it.
pub struct Picker {
    pub icon: &'static Icon,
    pub label: String,
    pub selected: Option<String>,
    /// There is something else to choose.
    pub enabled: bool,
    /// The open menu.
    pub choices: Option<Vec<Choice>>,
}

pub struct Pickers {
    pub left: Picker,
    pub right: Picker,
}

impl Pickers {
    pub fn of(&self, pane: &Pane) -> &Picker {
        if pane.left { &self.left } else { &self.right }
    }

    /// The name of where a copy from `pane` goes. None while it can't take one.
    pub fn destination(&self, pane: &Pane, other: &Pane) -> Option<&str> {
        let other = (!other.left_waiting).then(|| self.of(other))?;
        (!pane.left_waiting).then_some(other.label.as_str())
    }
}

impl Workspace {
    pub fn pickers(&self, owner: &str) -> Pickers {
        Pickers {
            left: self.left_picker(owner),
            right: self.right_picker(owner),
        }
    }

    fn open_servers(&self) -> impl Iterator<Item = &Server> {
        self.servers.iter().filter(|server| {
            matches!(
                self.connections.get(&server.id),
                Some(Connection::Connected { .. })
            )
        })
    }

    fn right_picker(&self, owner: &str) -> Picker {
        let server = self.servers.iter().find(|server| server.id == owner);
        let open = matches!(self.connections.get(owner),
            Some(Connection::Connected { files, .. }) if files.remote.as_ref().is_some_and(|pane| pane.source_menu));
        Picker {
            icon: server_icons::glyph(server.and_then(|server| server.icon.as_deref())),
            label: server.map_or("Remote", Server::display_name).to_owned(),
            selected: Some(owner.to_owned()),
            enabled: self.open_servers().any(|server| server.id != owner),
            choices: open.then(|| self.open_servers().map(Choice::server).collect()),
        }
    }

    /// Opens or closes the menu of pane `id`'s source.
    pub fn toggle_source_menu(&mut self, id: u64, tx: &mut Tx) {
        let Some(owner) = self.pane_owner(id) else {
            return;
        };
        if self.file_pane(id).is_none_or(|pane| pane.left) {
            self.toggle_left_menu(id, tx);
            return;
        }
        if self.file_pane(id).is_some_and(|pane| pane.source_menu) {
            self.close_source_menu(id, tx);
            return;
        }
        if !self.right_picker(&owner).enabled {
            return;
        }
        let current = self.open_servers().position(|server| server.id == owner);
        if let Some(pane) = self.file_pane_mut(id) {
            pane.source_menu = true;
            tx.focus_when_shown(
                option_key(pane.source_key(), current.unwrap_or_default()),
                false,
            );
        }
    }

    fn close_source_menu(&mut self, id: u64, tx: &mut Tx) {
        if let Some(pane) = self.file_pane_mut(id).filter(|pane| !pane.left) {
            if std::mem::take(&mut pane.source_menu) {
                tx.focus(pane.source_key(), false);
            }
        } else {
            self.close_left_menu(tx);
        }
    }

    fn choose_source(&mut self, id: u64, server: Option<String>, tx: &mut Tx) {
        if self.file_pane(id).is_none_or(|pane| pane.left) {
            self.choose_left(server, tx);
            return;
        }
        self.close_source_menu(id, tx);
        let Some(server) = server.filter(|server| self.selected.as_ref() != Some(server)) else {
            return;
        };
        self.select_session(&server, tx);
        // Stay in the pane the choice was made in.
        if let Some(Connection::Connected { files, view, .. }) = self.connections.get(&server)
            && *view != SessionView::Terminal
            && let Some(pane) = &files.remote
        {
            tx.focus(pane.list_key(), false);
        }
    }
}

impl Pane {
    /// The key of the button that names the pane's source.
    pub fn source_key(&self) -> &'static str {
        if self.left {
            "left-source"
        } else {
            "right-source"
        }
    }
}

fn option_key(source: &str, index: usize) -> String {
    format!("{source}-option/{index}")
}

/// The button before the path: the source's icon and name, with a chevron
/// when it opens a menu.
pub fn chip(pane: &Pane, picker: &Picker, t: &Theme) -> El {
    let id = pane.id;
    let named = pane.left_waiting || pane.width >= NAMED;
    let mut chip = row()
        .key(pane.source_key())
        .child_exit(rune::Transition::none())
        .h(28.)
        .px(if named { 6. } else { 4. })
        .gap(if named { 6. } else { 2. })
        .items_center()
        .radius(6.)
        .child(rune::icon(picker.icon, 16.).key("icon").color(t.text));
    if named {
        // The path keeps most of the row.
        let room = if pane.left_waiting { 0.7 } else { 0.24 };
        chip = chip.child(
            text(picker.label.as_str())
                .key("name")
                .font(type_::BODY_MEDIUM)
                .color(t.text)
                .max_w((pane.width * room).clamp(56., 200.))
                .truncate()
                .a11y_hidden(),
        );
    }
    let side = if pane.left { "Left" } else { "Right" };
    chip = chip.label(format!("{side} pane source: {}", picker.label));
    if !picker.enabled {
        return chip.help(picker.label.as_str());
    }
    button::ghost(chip.role("button").focusable(true), t)
        .help(format!("{} · {}", picker.label, shortcut("⌥L", "Alt+L")))
        .child(
            sized(IconName::ChevronDown, 12.)
                .key("chevron")
                .color(t.secondary_text),
        )
        .on_press(move |s: &mut App, tx: &mut Tx| s.ws.toggle_source_menu(id, tx))
}

/// The open menu of a pane's source, under its button.
pub fn menu(pane: &Pane, picker: &Picker, t: &Theme) -> Option<El> {
    let choices = picker.choices.as_ref()?;
    let id = pane.id;
    let source = pane.source_key();
    let keys = format!("{source}-menu");
    let panel = dropdown::panel(keys.clone(), t)
        .role("menu")
        .w(270.)
        .scroll(rune::ScrollSpec::default())
        .anchored(
            source,
            rune::Side::Bottom,
            rune::Align::Start,
            dropdown::GAP,
        )
        .modal_tx(true, move |s: &mut App, tx: &mut Tx| {
            s.ws.close_source_menu(id, tx)
        })
        .on_key(move |s: &mut App, event, tx: &mut Tx| match event.key {
            rune::Key::Down => {
                tx.focus_next_in(keys.clone(), true);
                true
            }
            rune::Key::Up => {
                tx.focus_previous_in(keys.clone(), true);
                true
            }
            rune::Key::Escape | rune::Key::Tab => {
                s.ws.close_source_menu(id, tx);
                true
            }
            _ => menu_key(s, id, event, tx),
        })
        .children(choices.iter().enumerate().map(|(index, choice)| {
            let server = choice.server.clone();
            dropdown::icon_item(
                option_key(source, index),
                Some(rune::icon(choice.icon, 16.).color(t.secondary_text)),
                &choice.name,
                choice.server == picker.selected,
                t,
            )
            .children(choice.address.as_ref().map(|address| {
                text(address.as_str())
                    .font(type_::META)
                    .color(t.secondary_text)
                    .max_w(120.)
                    .truncate()
            }))
            .on_press(move |s: &mut App, tx: &mut Tx| {
                s.ws.choose_source(id, server.clone(), tx);
            })
        }));
    Some(motion::pop(panel, -4., t.still))
}

/// "Copy to web-2 F5": the footer's button for the selection, with an arrow
/// towards where it goes. The key is F5 on every platform and works in the pane
/// that has the focus, so only that one shows it.
pub fn copy_button(pane: &Pane, destination: &str, active: bool, t: &Theme) -> El {
    let id = pane.id;
    let label = format!("Copy to {destination}");
    button::shell(
        format!("{}/copy-other", pane.key()),
        button::Variant::Secondary,
        t,
    )
    .label(format!("{label} (F5)"))
    .help(format!("{label} · F5"))
    .h(22.)
    .px(6.)
    .gap(4.)
    .child(sized(pane.copy_icon(), 14.).key("icon").color(t.text))
    .child(
        text(label)
            .key("label")
            .font(type_::META_MEDIUM)
            .color(t.text)
            .max_w((pane.width * if pane.width < WIDE { 0.42 } else { 0.5 }).clamp(80., 260.))
            .truncate()
            .a11y_hidden(),
    )
    .children((active && pane.width >= NAMED).then(|| {
        text("F5")
            .key("shortcut")
            .font(type_::META)
            .color(t.secondary_text)
            .ml(2.)
            .a11y_hidden()
    }))
    .on_press(move |s: &mut App, tx: &mut Tx| {
        if let Some(pane) = s.ws.file_pane(id) {
            tx.focus(pane.list_key(), false);
        }
        s.ws.copy_to_other(id, tx);
    })
}
