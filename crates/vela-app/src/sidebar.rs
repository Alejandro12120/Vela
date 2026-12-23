//! The server sidebar: 232 px wide, the "Servers" heading with the add button,
//! pinned and unpinned groups that reorder by dragging with a spring, the pin
//! button, the row menu and the footer with Settings and the updater. Rows show
//! the server's icon beside its name and the status dot under the icon, beside
//! `user@host`.

use rune::{
    Align, Anim, Color, Drag, El, Key, Phase, PointerPress, Side, Spring, Transition, Tx, col, el,
    row, text,
};
use vela_core::config::Server;

use crate::{
    App,
    components::{
        button::{self, Variant, button, icon_button},
        menu::{menu_item, separator},
        motion,
        status_dot::status_dot,
    },
    icons::{IconName, icon, sized},
    server_icons,
    theme::{Theme, type_},
    workspace::{Connection, UpdateState, Workspace},
};

pub const WIDTH: f32 = 232.;
/// Height of a server card.
pub const CARD_H: f32 = 46.;
/// A card plus the 2 px gap below it.
pub const ROW_H: f32 = 48.;
const HEADER_H: f32 = 24.;
/// A 1 px line with 6 px above and below.
const DIVIDER_H: f32 = 13.;
/// An empty group shows a drop zone the size of one row.
const ZONE_H: f32 = ROW_H;
const LIST_END: f32 = 8.;
/// Where the list starts in the window: padding, heading and gap.
pub const LIST_TOP: f32 = 52.;
/// How far past the edge of its slot a dragged card's centre keeps the slot.
const SLOT_HOLD: f32 = 4.;
const PIN_W: f32 = 24.;
/// The pin button's part of a card's text area, with a gap before it.
const PIN_ROOM: f32 = PIN_W + 4.;
/// Pointer travel before a press on a row becomes a drag.
const DRAG_THRESHOLD: f32 = 4.;
pub const MENU_WIDTH: f32 = 200.;

/// Where a dragged server would land: a group and a slot among the other
/// servers of that group (the dragged one excluded).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Target {
    pub pinned: bool,
    pub index: usize,
}

/// The state of a card being dragged by the user.
#[derive(Clone, Debug)]
pub struct ServerReorder {
    pub id: String,
    /// Cursor y minus the card top at drag start.
    pub grab_offset_y: f32,
    /// Cursor y in list coordinates.
    pub pointer_y: f32,
    pub target: Target,
    /// Held by a development hook: no pointer drives it.
    pub held: bool,
}

/// Positions of everything in the list, in px from the top of the content.
#[derive(Debug, PartialEq)]
pub struct Layout<T> {
    pub rows: Vec<(T, f32)>,
    pub header: Option<f32>,
    pub divider: Option<f32>,
    /// Drop zones of empty groups, pinned first, with whether the target is there.
    pub zones: [Option<(f32, bool)>; 2],
    pub height: f32,
}

impl Layout<&str> {
    pub fn row_y(&self, id: &str) -> Option<f32> {
        self.rows
            .iter()
            .find(|(row, _)| *row == id)
            .map(|(_, y)| *y)
    }
}

/// Lays out the groups. While `drag` is set, its server is left out and an
/// empty slot one row high is opened at its target. Groups follow the stored
/// order of `pinned` and `unpinned`.
pub fn layout<'a>(
    pinned: &[&'a str],
    unpinned: &[&'a str],
    drag: Option<(&str, Target)>,
) -> Layout<&'a str> {
    layout_groups(
        pinned.iter().copied(),
        unpinned.iter().copied(),
        !pinned.is_empty(),
        |id| id,
        drag,
    )
}

fn layout_groups<'a, T>(
    mut pinned: impl Iterator<Item = T>,
    mut unpinned: impl Iterator<Item = T>,
    grouped: bool,
    id: impl Fn(&T) -> &'a str,
    drag: Option<(&str, Target)>,
) -> Layout<T> {
    let dragged = drag.map(|(id, _)| id);
    let mut layout = Layout {
        rows: Vec::new(),
        header: None,
        divider: None,
        zones: [None, None],
        height: 0.,
    };
    let mut y = 0.;
    for group in 0..2 {
        let is_pinned = group == 0;
        if is_pinned && grouped {
            layout.header = Some(y);
            y += HEADER_H;
        }
        if !is_pinned && grouped {
            layout.divider = Some(y + 6.);
            y += DIVIDER_H;
        }
        if is_pinned && !grouped {
            continue;
        }
        let gap = drag.is_some_and(|(_, target)| target.pinned == is_pinned);
        let slot = drag.map_or(usize::MAX, |(_, target)| target.index);
        let placed = |servers: &mut dyn Iterator<Item = T>, rows: &mut Vec<_>| {
            let mut count = 0;
            for server in servers {
                if Some(id(&server)) != dragged {
                    let shift = usize::from(gap && count >= slot);
                    rows.push((server, y + (count + shift) as f32 * ROW_H));
                    count += 1;
                }
            }
            count
        };
        let count = if is_pinned {
            placed(&mut pinned, &mut layout.rows)
        } else {
            placed(&mut unpinned, &mut layout.rows)
        };
        if count == 0 {
            if drag.is_some() {
                layout.zones[group] = Some((y, gap));
                y += ZONE_H;
            }
        } else {
            y += (count + usize::from(gap)) as f32 * ROW_H;
        }
    }
    layout.height = y + LIST_END;
    layout
}

/// The slot under a dragged card. `pinned_len` and `unpinned_len` count the
/// servers without the dragged one, `current` is the target shown now, `centre`
/// is the card centre and `pointer` the cursor, both in list coordinates.
///
/// The group boundary is read from the layout as shown, where the open slot
/// of `current` makes its group one row taller. A card therefore has to cross
/// the divider to leave a group and cross it back to return.
///
/// Within a group the card keeps its slot until its centre is [`SLOT_HOLD`]
/// past the edge, so a pointer resting there doesn't switch back and forth.
///
/// Without pinned servers there is no pinned group in the list, so the cursor
/// above the list means the heading, which turns into the drop zone while dragging.
pub fn target_for(
    pinned_len: usize,
    unpinned_len: usize,
    grouped: bool,
    current: Target,
    pointer: f32,
    centre: f32,
) -> Target {
    let slot = |pinned: bool, top: f32| {
        let y = centre - top;
        let held = current.index as f32 * ROW_H;
        if current.pinned == pinned && (held - SLOT_HOLD..held + ROW_H + SLOT_HOLD).contains(&y) {
            current.index
        } else {
            (y / ROW_H).floor().max(0.) as usize
        }
    };
    if !grouped {
        return if pointer < 0. {
            Target {
                pinned: true,
                index: 0,
            }
        } else {
            Target {
                pinned: false,
                index: slot(false, 0.).min(unpinned_len),
            }
        };
    }
    let pinned_size = if pinned_len == 0 {
        ZONE_H
    } else {
        (pinned_len + usize::from(current.pinned)) as f32 * ROW_H
    };
    let divider_middle = HEADER_H + pinned_size + DIVIDER_H / 2.;
    if centre < divider_middle {
        Target {
            pinned: true,
            index: slot(true, HEADER_H).min(pinned_len),
        }
    } else {
        let top = HEADER_H + pinned_size + DIVIDER_H;
        Target {
            pinned: false,
            index: slot(false, top).min(unpinned_len),
        }
    }
}

/// The top of the dragged card, kept inside the list.
pub fn card_top(reorder: &ServerReorder, height: f32) -> f32 {
    (reorder.pointer_y - reorder.grab_offset_y).clamp(0., (height - LIST_END - ROW_H).max(0.))
}

/// The centre of a server's row below the title bar, for development hooks.
pub fn row_centre(servers: &[Server], id: &str) -> Option<(f32, f32)> {
    let (pinned, unpinned) = split(servers);
    let y = layout(&pinned, &unpinned, None).row_y(id)?;
    Some((WIDTH / 2., LIST_TOP + y + CARD_H / 2.))
}

/// The ids of the pinned and the unpinned servers, each in stored order.
pub fn split(servers: &[Server]) -> (Vec<&str>, Vec<&str>) {
    let mut groups = [Vec::new(), Vec::new()];
    for server in servers {
        groups[usize::from(!server.pinned)].push(server.id.as_str());
    }
    let [pinned, unpinned] = groups;
    (pinned, unpinned)
}

/// The floating menu of a server row, at a point in window coordinates.
#[derive(Clone, Debug)]
pub struct RowMenu {
    pub id: String,
    pub x: f32,
    pub y: f32,
    /// Whether MCP was on when the menu opened. mcp.toml may finish loading
    /// while the menu is open, and an item that goes then would leave another
    /// one, such as Delete, under a press on its neighbour.
    pub mcp: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowAction {
    Session,
    Pin,
    Edit,
    Mcp,
    Duplicate,
    Delete,
}

// ----- View -----

pub const LIST_KEY: &str = "sidebar/list";
pub const MENU_KEY: &str = "server-menu";

pub fn row_key(id: &str) -> String {
    format!("server-row/{id}")
}

pub fn select_key(id: &str) -> String {
    format!("server-row/{id}/select")
}

pub fn pin_key(id: &str) -> String {
    format!("server-row/{id}/pin")
}

/// The springing sidebar column. Its body keeps the full width and is
/// clipped while the column opens or closes.
pub fn view(ws: &Workspace, t: &Theme) -> El {
    let column = el()
        .key("sidebar")
        .h_full()
        .w(if ws.sidebar_visible { WIDTH } else { 0. })
        .clip_soft(0.)
        .frame_motion(motion::spring());
    if ws.sidebar_visible {
        column.child(motion::fade(body(ws, t), t.still))
    } else {
        column
    }
}

fn body(ws: &Workspace, t: &Theme) -> El {
    let grouped = ws.servers.iter().any(|server| server.pinned);
    let reorder = ws.reorder.as_ref();
    // Without pinned servers the heading becomes the pinned drop zone while dragging.
    let heading_zone = reorder.filter(|_| !grouped);
    let mut heading = row()
        .key("sidebar/heading")
        .child_exit(Transition::none())
        .items_center()
        .justify_between()
        .h(32.);
    heading = match heading_zone {
        Some(reorder) => heading.child(
            drop_zone("Drop here to pin", reorder.target.pinned, t)
                .key("sidebar/heading-zone")
                .w_full()
                .h_full(),
        ),
        None => heading.child(
            text("Servers")
                .key("sidebar/title")
                .font(type_::BODY_MEDIUM)
                .color(t.text),
        ),
    };
    if ws.dir.is_some() && heading_zone.is_none() {
        heading = heading.child(
            icon_button(
                "sidebar/add",
                "Add Server",
                IconName::Plus,
                Variant::Secondary,
                t,
            )
            .help("Add Server")
            .size(28., 28.)
            .px(0.)
            .on_press(|s: &mut App, tx: &mut Tx| s.ws.open_form(None, tx)),
        );
    }
    let sidebar = col()
        .key("sidebar/body")
        .child_exit(Transition::none())
        .w(WIDTH)
        .h_full()
        .min_h(0.)
        .border_sides([0., 1., 0., 0.], t.border)
        .fill(t.chrome(t.sidebar))
        .padding(12.)
        .pt(12. + ws.environment.get().titlebar)
        .gap(8.)
        .child(heading);
    if ws.servers.is_empty() {
        if ws.dir.is_none() {
            return sidebar;
        }
        return sidebar
            .child(
                col()
                    .key("sidebar/empty")
                    .items_start()
                    .gap(8.)
                    .py(8.)
                    .child(text("No servers").font(type_::BODY).color(t.secondary_text))
                    .child(
                        button("sidebar/add-first", "Add Server", Variant::Secondary, t)
                            .on_press(|s: &mut App, tx: &mut Tx| s.ws.open_form(None, tx)),
                    ),
            )
            .child(el().key("sidebar/space").grow(1.))
            .child(footer(ws, t));
    }

    let drag = reorder.map(|reorder| (reorder.id.as_str(), reorder.target));
    let positions = layout_groups(
        ws.servers.iter().filter(|server| server.pinned),
        ws.servers.iter().filter(|server| !server.pinned),
        grouped,
        |server| server.id.as_str(),
        drag,
    );
    let mut content = el().key("sidebar/content").w_full().h(positions.height);
    if let Some(y) = positions.header {
        content = content.child(
            group_header("Pinned", t)
                .key("sidebar/pinned-header")
                .absolute(0., y)
                .w_full(),
        );
    }
    if let Some(y) = positions.divider {
        content = content.child(
            // Moves with the cards around it.
            el().key("sidebar/divider")
                .frame_motion(motion::reorder_spring())
                .absolute(0., y)
                .w_full()
                .h(1.)
                .fill(t.border),
        );
    }
    for (group, zone) in positions.zones.iter().enumerate() {
        let Some((y, active)) = *zone else { continue };
        let label = if group == 0 {
            "Drop here to pin"
        } else {
            "Drop here to unpin"
        };
        content = content.child(
            drop_zone(label, active, t)
                .key(if group == 0 {
                    "sidebar/empty-pinned"
                } else {
                    "sidebar/empty-unpinned"
                })
                .absolute(0., y)
                .w_full()
                .h(CARD_H),
        );
    }
    for &(server, y) in &positions.rows {
        content = content.child(server_row(server, y, false, ws, t));
    }
    // The dragged card stays the same element, so the gesture keeps running,
    // and follows the pointer above the others.
    if let Some(reorder) = reorder
        && let Some(server) = ws.servers.iter().find(|server| server.id == reorder.id)
    {
        content = content.child(server_row(
            server,
            card_top(reorder, positions.height),
            true,
            ws,
            t,
        ));
    }
    sidebar
        .child(
            col()
                .key(LIST_KEY)
                .grow(1.)
                .min_h(0.)
                // To the sidebar's edges, so a lifted card's shadow is whole.
                .mx(-12.)
                .px(12.)
                .scroll(rune::ScrollSpec::default())
                .child(content),
        )
        .child(footer(ws, t))
}

fn footer(ws: &Workspace, t: &Theme) -> El {
    col()
        .key("sidebar/footer")
        .child_exit(Transition::none())
        .children(update_banner(ws, t))
        .child(
            row()
                .key("sidebar/buttons")
                .items_center()
                .justify_between()
                .pt(8.)
                .border_sides([1., 0., 0., 0.], t.border)
                .child(settings_button(ws, t))
                .child(update_button(ws, t)),
        )
}

fn update_banner(ws: &Workspace, t: &Theme) -> Option<El> {
    match &ws.update_state {
        UpdateState::Installing { progress, .. } => {
            let progress = progress.clamp(0., 1.);
            Some(motion::fade(
                el().key("update-progress").pb(8.).child(
                    el().w_full()
                        .h(6.)
                        .radius(3.)
                        .clip_rounded(3.)
                        .fill(t.selection)
                        .child(
                            el().key("update-progress-fill")
                                .h_full()
                                .w_frac(progress)
                                .radius(3.)
                                .fill(t.accent)
                                .frame_motion(motion::spring()),
                        ),
                ),
                t.still,
            ))
        }
        UpdateState::Available {
            error: Some(message),
            ..
        } => Some(motion::fade(
            text(message.clone())
                .key("update-error")
                .font(type_::META)
                .color(t.danger)
                .truncate()
                .pb(8.),
            t.still,
        )),
        _ => None,
    }
}

fn square(key: &'static str, label: &str) -> El {
    row()
        .key(key)
        .child_exit(Transition::none())
        .role("button")
        .label(label)
        .size(26., 26.)
        .items_center()
        .justify_center()
        .radius(6.)
        .border(1., Color::TRANSPARENT)
}

fn settings_button(ws: &Workspace, t: &Theme) -> El {
    let settings = square("settings", "Settings").focusable(true).help(format!(
        "Settings · {}",
        crate::keys::shortcut("⌘,", "Ctrl+,")
    ));
    button::pill(settings, ws.settings_page.open, t)
        .child(sized(IconName::Settings, 15.).color(t.text))
        .on_press(|s: &mut App, tx: &mut Tx| s.ws.open_settings(tx))
}

pub fn update_tooltip(state: &UpdateState) -> (String, Vec<String>) {
    match state {
        UpdateState::Idle => ("Check for updates".into(), Vec::new()),
        UpdateState::Checking => ("Checking for updates…".into(), Vec::new()),
        UpdateState::Available { release, .. } => (
            if release.is_downgrade {
                format!("Return to the latest stable version · v{}", release.version)
            } else {
                format!("Download update · v{}", release.version)
            },
            release
                .changelog
                .as_deref()
                .map(vela_core::updater::changelog_preview)
                .unwrap_or_default(),
        ),
        UpdateState::Installing { progress, .. } => (
            format!("Installing update… {:.0}%", progress * 100.),
            Vec::new(),
        ),
    }
}

fn update_button(ws: &Workspace, t: &Theme) -> El {
    let (label, details) = update_tooltip(&ws.update_state);
    let mut tooltip = label.clone();
    for detail in details {
        tooltip.push('\n');
        tooltip.push_str(&detail);
    }
    let base = square("update-button", &label).help(tooltip);
    let active = |base: El| button::pill(base.focusable(true), false, t);
    let busy = |base: El| base.fill(button::neutral(t).0).opacity(0.75);
    match &ws.update_state {
        UpdateState::Idle => active(base)
            .child(sized(IconName::RefreshCw, 15.).color(t.text))
            .on_press(|s: &mut App, tx: &mut Tx| s.ws.check_for_updates(tx)),
        UpdateState::Checking => busy(base).child(
            motion::spin(sized(IconName::RefreshCw, 15.).color(t.secondary_text))
                .key("update-check-spin"),
        ),
        UpdateState::Available { .. } => active(base)
            .child(sized(IconName::CircleArrowDown, 15.).color(t.accent))
            .on_press(|s: &mut App, tx: &mut Tx| s.ws.confirm_update(tx)),
        UpdateState::Installing { .. } => {
            busy(base).child(sized(IconName::CircleArrowDown, 15.).color(t.secondary_text))
        }
    }
}

fn group_header(label: &'static str, t: &Theme) -> El {
    row()
        .items_center()
        .h(HEADER_H)
        .px(8.)
        .child(text(label).font(type_::META_MEDIUM).color(t.secondary_text))
}

/// Shown while dragging where a group has no servers.
fn drop_zone(label: &'static str, active: bool, t: &Theme) -> El {
    let zone = row()
        .items_center()
        .justify_center()
        .radius(6.)
        .border(1., if active { t.accent } else { t.control_border })
        .border_dash(4., 3.);
    if active {
        zone.fill(t.selection)
            .child(text(label).font(type_::META).color(t.text))
    } else {
        zone.child(text(label).font(type_::META).color(t.secondary_text))
    }
}

pub fn status(connection: Option<&Connection>, t: &Theme) -> (&'static str, Color) {
    match connection {
        Some(Connection::Connecting { .. }) => ("Connecting", t.warning),
        Some(Connection::Disconnecting) => ("Disconnecting", t.warning),
        Some(Connection::Connected { .. }) => ("Connected", t.success),
        Some(Connection::Error(_)) => ("Error", t.danger),
        None => ("Disconnected", t.secondary_text),
    }
}

/// Line 1: the server's icon and name. Line 2: the status dot, centred
/// under the icon, and `user@host`. Both end before the pin button whether it
/// shows or not, so they keep their place when it appears.
fn labels(server: &Server, connection: Option<&Connection>, t: &Theme) -> El {
    let (_, color) = status(connection, t);
    let pulse = matches!(connection, Some(Connection::Connecting { .. }));
    col()
        .grow(1.)
        .shrink()
        .min_w(0.)
        .pr(PIN_ROOM)
        .child(
            row()
                .items_center()
                .gap(8.)
                .child(server_icons::view(server.icon.as_deref(), 16.).color(t.text))
                .child(
                    text(server.display_name())
                        .font(type_::BODY_MEDIUM)
                        .color(t.text)
                        .shrink()
                        .truncate()
                        .a11y_hidden(),
                ),
        )
        .child(
            row()
                .items_center()
                .gap(8.)
                .child(
                    row()
                        .w(16.)
                        .justify_center()
                        .child(status_dot(color, pulse)),
                )
                .child(
                    text(format!("{}@{}", server.user, server.host))
                        .font(type_::META)
                        .color(t.secondary_text)
                        .shrink()
                        .truncate()
                        .a11y_hidden(),
                ),
        )
}

fn server_row(server: &Server, y: f32, floating: bool, ws: &Workspace, t: &Theme) -> El {
    let id = server.id.clone();
    let selected = ws.selected.as_deref() == Some(id.as_str());
    let menu_open = ws.row_menu.as_ref().is_some_and(|menu| menu.id == id);
    let connection = ws.connections.get(&id);
    let (status_label, _) = status(connection, t);
    let shown = selected || menu_open;
    let endpoint = format!("{}@{}", server.user, server.host);

    let select = {
        let id = id.clone();
        move |s: &mut App, tx: &mut Tx| s.ws.select_session(&id, tx)
    };
    let open = {
        let id = id.clone();
        move |s: &mut App, tx: &mut Tx| s.ws.connect(&id, tx)
    };
    let keyboard = {
        let id = id.clone();
        move |s: &mut App, event: &rune::KeyEvent, tx: &mut Tx| {
            if matches!(event.key, Key::Enter) || event.key == Key::Text(" ".into()) {
                s.ws.select_session(&id, tx);
                s.ws.connect(&id, tx);
                return true;
            }
            false
        }
    };
    let menu = {
        let id = id.clone();
        move |s: &mut App, press: PointerPress, tx: &mut Tx| {
            s.ws.open_row_menu(&id, press.x, press.y, tx);
        }
    };
    let pin = {
        let id = id.clone();
        move |s: &mut App, _: &mut Tx| s.ws.toggle_pin(&id)
    };
    let mut area = row()
        .key(select_key(&id))
        .role("button")
        .label(format!(
            "{}, {endpoint}, {status_label}",
            server.display_name()
        ))
        .focusable(true)
        .grow(1.)
        .shrink()
        .min_w(0.)
        .h_full()
        .items_center()
        .px(8.)
        .gap(8.)
        .radius(6.)
        // The row whose menu is open has the edge of an open button. The
        // selected row only has a fill.
        .border(
            1.,
            if menu_open {
                t.control_border
            } else {
                Color::TRANSPARENT
            },
        )
        .focus_border(t.accent)
        .no_focus_ring()
        .child(labels(server, connection, t))
        .on_key(keyboard)
        .on_press(select)
        .on_double_press(open)
        .on_secondary_press(menu)
        .on_drag(row_drag(id.clone()));
    if floating {
        // The card that follows the pointer while a drag is in progress. It
        // stays the same element so the gesture keeps running.
        area = area.fill(t.raised).shadow(4., 12., t.overlay);
    } else if !selected {
        area = area.hover_fill(t.hover);
    }
    let mut pin_button = row()
        .key(pin_key(&id))
        .role("button")
        .label(if server.pinned { "Unpin" } else { "Pin" })
        .help(if server.pinned { "Unpin" } else { "Pin" })
        .absolute(WIDTH - 24. - PIN_W - 6., (CARD_H - 28.) / 2.)
        .size(PIN_W, 28.)
        .items_center()
        .justify_center()
        .radius(6.)
        .border(1., Color::TRANSPARENT);
    pin_button = button::ghost(pin_button, t)
        .child(
            icon(if server.pinned {
                IconName::PinOff
            } else {
                IconName::Pin
            })
            .color(if server.pinned {
                t.text
            } else {
                t.secondary_text
            }),
        )
        .on_press(pin);
    pin_button = if floating {
        pin_button.opacity(0.)
    } else if shown {
        pin_button.focusable(true)
    } else {
        pin_button.group_opacity(0., 1.)
    };
    let mut card = row()
        .key(format!("{}/card", row_key(&id)))
        .hover_group()
        .w_full()
        .h(CARD_H)
        .items_center()
        .radius(6.)
        .child(area)
        .child(pin_button);
    if selected && !floating {
        card = card.fill(t.selection);
    } else if menu_open {
        card = card.fill(t.hover);
    }
    let row = el()
        .key(row_key(&id))
        .absolute(0., y)
        .w_full()
        .h(ROW_H)
        .pb(2.)
        .child(card);
    if floating {
        row.frame_motion(Anim::INSTANT).raise()
    } else {
        row.frame_motion(motion::reorder_spring())
    }
}

/// The press-and-drag gesture on a row: past a few points it lifts the card
/// and follows the pointer; release over the sidebar drops it, anywhere else
/// or Escape puts it back.
///
/// Rune applies what a drag's moves change at once unless they ask for motion.
/// A pointer sends several moves per frame and one that doesn't ask makes the
/// whole frame instant, so every move asks, not only one that changes the slot.
/// The dragged card has no motion of its own and stays under the pointer.
fn row_drag(id: String) -> impl Fn(&mut App, &mut Drag, &mut Tx) + 'static {
    move |s: &mut App, drag: &mut Drag, tx: &mut Tx| match drag.phase {
        Phase::Down => {
            // Where the press landed, in list coordinates.
            let (pinned, unpinned) = split(&s.ws.servers);
            let top = layout(&pinned, &unpinned, None).row_y(&id).unwrap_or(0.);
            drag.data = top + drag.y;
            drag.data_xy = [drag.y, 0.];
        }
        Phase::Move => {
            tx.animated();
            // The lifted card's fill hides what it passes over from the start.
            tx.color_motion(Spring::NONE);
            let pointer = drag.data + drag.dy;
            if s.ws.reorder.is_none() {
                if drag.dx.hypot(drag.dy) < DRAG_THRESHOLD {
                    return;
                }
                s.ws.begin_reorder(&id, drag.data_xy[0]);
            }
            s.ws.reorder_move(pointer);
        }
        Phase::Up => {
            if s.ws.reorder.is_none() {
                return;
            }
            let inside = !drag.cancelled
                && !drag.escaped
                && (0.0..=WIDTH).contains(&drag.window[0])
                && drag.data + drag.dy >= -(LIST_TOP - 12.);
            s.ws.finish_reorder(inside);
            tx.animated();
        }
    }
}

/// The floating menu opened by right-clicking a server row.
/// The menu of a server's row. MCP access is on it while MCP is on.
pub fn row_menu(menu: &RowMenu, server: &Server, connection: Option<&Connection>, t: &Theme) -> El {
    let connected = matches!(connection, Some(Connection::Connected { .. }));
    let working = matches!(
        connection,
        Some(Connection::Connecting { .. } | Connection::Disconnecting)
    );
    let mut items: Vec<(RowAction, IconName, &'static str, bool, bool)> = vec![
        (
            RowAction::Session,
            if connected {
                IconName::Unplug
            } else {
                IconName::Plug
            },
            if connected { "Disconnect" } else { "Connect" },
            !working,
            false,
        ),
        (
            RowAction::Pin,
            if server.pinned {
                IconName::PinOff
            } else {
                IconName::Pin
            },
            if server.pinned { "Unpin" } else { "Pin" },
            true,
            false,
        ),
        (RowAction::Edit, IconName::Pencil, "Edit…", !working, false),
        (RowAction::Mcp, IconName::Shield, "MCP Access…", true, false),
        (
            RowAction::Duplicate,
            IconName::Copy,
            "Duplicate…",
            true,
            false,
        ),
        (
            RowAction::Delete,
            IconName::Trash,
            "Delete…",
            !working,
            true,
        ),
    ];
    items.retain(|(action, ..)| menu.mcp || !matches!(action, RowAction::Mcp));
    let item = |index: usize| {
        let (action, name, label, enabled, danger) = items[index];
        let item = menu_item(
            format!("{MENU_KEY}/{index}"),
            name,
            label,
            "",
            enabled,
            danger,
            t,
        );
        if enabled {
            item.on_press(move |s: &mut App, tx: &mut Tx| s.ws.row_menu_action(action, tx))
        } else {
            item
        }
    };
    let last = items.len() - 1;
    motion::pop(
        col()
            .key(MENU_KEY)
            .role("menu")
            .label("Server")
            .anchored_rect([menu.x, menu.y, 0., 0.], Side::Bottom, Align::Start, 0.)
            .w(MENU_WIDTH)
            .padding(4.)
            .radius(8.)
            .border(1., t.border)
            .fill(t.raised)
            .shadow(4., 16., t.overlay)
            .modal(true, |s: &mut App| s.ws.dismiss_row_menu())
            // Scrolling the list away from the menu closes it.
            .modal_wheel_outside(true)
            .on_key(|_: &mut App, event, tx: &mut Tx| match event.key {
                Key::Down => {
                    tx.focus_next_in(MENU_KEY, true);
                    true
                }
                Key::Up => {
                    tx.focus_previous_in(MENU_KEY, true);
                    true
                }
                _ => false,
            })
            .children((0..last).map(item))
            .child(separator(t).key(format!("{MENU_KEY}/separator")).mx(4.))
            .child(item(last)),
        // From below, so that no item is under the pointer that opened it.
        4.,
        t.still,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(pinned: bool, index: usize) -> Target {
        Target { pinned, index }
    }

    #[test]
    fn only_pinned_servers_bring_a_header_and_a_divider() {
        let without = layout(&[], &["a", "b"], None);
        assert_eq!(without.rows, [("a", 0.), ("b", ROW_H)]);
        assert_eq!((without.header, without.divider), (None, None));
        assert_eq!(without.height, 2. * ROW_H + LIST_END);

        let with = layout(&["p", "q"], &["a"], None);
        assert_eq!(with.header, Some(0.));
        assert_eq!(with.rows[0], ("p", HEADER_H));
        assert_eq!(with.rows[1], ("q", HEADER_H + ROW_H));
        let divider = HEADER_H + 2. * ROW_H;
        assert_eq!(with.divider, Some(divider + 6.));
        assert_eq!(with.rows[2], ("a", divider + DIVIDER_H));
    }

    #[test]
    fn dragging_opens_a_gap_and_closes_the_origin() {
        // Dragging "b" to the front of its group.
        let layout = layout(&["a", "b", "c"], &["u"], Some(("b", target(true, 0))));
        assert_eq!(layout.row_y("b"), None);
        assert_eq!(layout.row_y("a"), Some(HEADER_H + ROW_H));
        assert_eq!(layout.row_y("c"), Some(HEADER_H + 2. * ROW_H));
        // The group still has three slots, so the unpinned group stays put.
        assert_eq!(layout.row_y("u"), Some(HEADER_H + 3. * ROW_H + DIVIDER_H));
        // Dragging it into the other group moves rows of both.
        let layout = super::layout(&["a", "b", "c"], &["u"], Some(("b", target(false, 0))));
        assert_eq!(layout.row_y("c"), Some(HEADER_H + ROW_H));
        assert_eq!(
            layout.row_y("u"),
            Some(HEADER_H + 2. * ROW_H + DIVIDER_H + ROW_H)
        );
    }

    #[test]
    fn empty_groups_show_a_zone_as_one_slot() {
        // The only unpinned server leaves its group.
        let layout = layout(&["a"], &["u"], Some(("u", target(true, 1))));
        let zone = HEADER_H + 2. * ROW_H + DIVIDER_H;
        assert_eq!(layout.zones, [None, Some((zone, false))]);
        // Dropping it back highlights the zone.
        let layout = super::layout(&["a"], &["u"], Some(("u", target(false, 0))));
        assert_eq!(layout.zones[1].map(|(_, active)| active), Some(true));
        // The only pinned server leaves: its slot becomes a zone of the same height.
        let layout = super::layout(&["p"], &["u"], Some(("p", target(false, 1))));
        assert_eq!(layout.zones[0], Some((HEADER_H, false)));
        assert_eq!(layout.row_y("u"), Some(HEADER_H + ROW_H + DIVIDER_H));
    }

    #[test]
    fn target_follows_the_card_centre_within_a_group() {
        // Four other pinned servers; the dragged card was in slot `from`. The
        // centre is `rows` below the top of the group.
        for (from, rows, slot) in [
            (0, 0., 0),
            (0, 0.99, 0),
            (0, 1., 0),
            (0, 1.1, 1),
            (0, 2.5, 2),
            (0, 3.9, 3),
            // Past the last row it is the end of the group.
            (0, 4.2, 4),
            (0, 4.9, 4),
            // Above the header it is the first slot.
            (0, (-30. - HEADER_H) / ROW_H, 0),
            // The second card moved by 0, 0.4, 0.6, 1.4 and 1.6 rows: the last
            // one skips two slots.
            (1, 1.5, 1),
            (1, 1.9, 1),
            (1, 2.1, 2),
            (1, 2.9, 2),
            (1, 3.1, 3),
        ] {
            let centre = HEADER_H + rows * ROW_H;
            let got = target_for(4, 2, true, target(true, from), 0., centre);
            assert_eq!(got, target(true, slot), "slot {from}, {rows} rows down");
        }
    }

    #[test]
    fn a_card_resting_on_an_edge_keeps_its_slot() {
        let edge = HEADER_H + 2. * ROW_H;
        for start in [1, 2] {
            let mut current = target(true, start);
            for jitter in [1., -1., 2., -3., 3., -2.] {
                current = target_for(4, 2, true, current, 0., edge + jitter);
                assert_eq!(current, target(true, start), "jitter {jitter}");
            }
        }
        let past = |start, y| target_for(4, 2, true, target(true, start), 0., edge + y).index;
        assert_eq!((past(1, 5.), past(2, -5.)), (2, 1));
    }

    #[test]
    fn crossing_the_divider_switches_the_group() {
        // Pinned [a, b, c] and unpinned [x, y, z] besides the dragged one.
        let leaving = |centre| target_for(3, 3, true, target(true, 3), 0., centre);
        let divider_middle = HEADER_H + 4. * ROW_H + DIVIDER_H / 2.;
        assert_eq!(leaving(divider_middle - 0.5), target(true, 3));
        assert_eq!(leaving(divider_middle + 0.5), target(false, 0));
        // Once in the other group its slot is open there, so the divider has moved up.
        let returning = |centre| target_for(3, 3, true, target(false, 0), 0., centre);
        let divider_middle = HEADER_H + 3. * ROW_H + DIVIDER_H / 2.;
        assert_eq!(returning(divider_middle + 0.5), target(false, 0));
        assert_eq!(returning(divider_middle - 0.5), target(true, 3));
        let unpinned_top = HEADER_H + 3. * ROW_H + DIVIDER_H;
        assert_eq!(returning(unpinned_top + 1.5 * ROW_H), target(false, 1));
        assert_eq!(returning(unpinned_top + 40. * ROW_H), target(false, 3));
    }

    #[test]
    fn an_empty_group_is_a_single_slot() {
        // No other pinned server: the zone is one row, the divider follows it.
        let divider_middle = HEADER_H + ZONE_H + DIVIDER_H / 2.;
        let from_zone = |centre| target_for(0, 2, true, target(true, 0), 0., centre);
        assert_eq!(from_zone(divider_middle - 1.), target(true, 0));
        assert_eq!(from_zone(divider_middle + 1.), target(false, 0));
        // No other unpinned server.
        let unpinned_top = HEADER_H + 2. * ROW_H + DIVIDER_H;
        assert_eq!(
            target_for(2, 0, true, target(false, 0), 0., unpinned_top + 30.),
            target(false, 0)
        );
    }

    #[test]
    fn without_pinned_servers_the_heading_is_the_pinned_zone() {
        let at = |pointer, centre| target_for(0, 3, false, target(false, 0), pointer, centre);
        assert_eq!(at(-5., 20.), target(true, 0));
        assert_eq!(at(5., 20.), target(false, 0));
        assert_eq!(at(60., 1.5 * ROW_H), target(false, 1));
        assert_eq!(at(400., 400.), target(false, 3));
    }

    #[test]
    fn the_card_stays_inside_the_list() {
        let reorder = |pointer_y| ServerReorder {
            id: "a".into(),
            grab_offset_y: 10.,
            pointer_y,
            target: target(false, 0),
            held: false,
        };
        let height = 4. * ROW_H + LIST_END;
        assert_eq!(card_top(&reorder(-50.), height), 0.);
        assert_eq!(card_top(&reorder(60.), height), 50.);
        assert_eq!(card_top(&reorder(900.), height), 3. * ROW_H);
    }
}
