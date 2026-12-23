//! The server sidebar: 232 px wide, with the search and the add button over the
//! list, whose groups are what is open, the pinned servers and the others. The
//! last two reorder by dragging with a spring and with Alt and the arrows.
//! Below, the footer with Settings and the updater. A row has one line or two,
//! as Settings → Interface says.

use std::collections::HashMap;

use rune::{
    Align, Anim, Color, Drag, El, Key, KeyEvent, Phase, PointerPress, ScrollPos, Side, Spring,
    TextEdit, Transition, Tx, col, el, row, text,
};
use vela_core::{config::Server, settings::ServerListStyle};

use crate::{
    App,
    activity::{ServerActivity, server_activity},
    components::{
        button::{self, Variant, button, icon_button},
        menu::{menu_item, separator},
        motion,
        status_dot::status_dot,
        text_input::{self, Edits as _},
    },
    details::label_width,
    dev,
    icons::{IconName, icon, sized},
    server_icons,
    server_search::ServerQuery,
    theme::{Theme, type_},
    workspace::{Connection, UpdateState, Workspace},
};

pub const WIDTH: f32 = 232.;
/// Height of a card with two lines.
const CARD_H: f32 = 46.;
const COMPACT_CARD_H: f32 = 28.;
/// Between two cards.
const CARD_GAP: f32 = 2.;
const HEADER_H: f32 = 24.;
/// Above the header of a group that follows another.
const GROUP_GAP: f32 = 6.;
const LIST_END: f32 = 8.;
/// Where the list starts in the window: padding, search and gap.
pub const LIST_TOP: f32 = 52.;
/// How far past the edge of its slot a dragged card's centre keeps the slot.
const SLOT_HOLD: f32 = 4.;
const PIN_W: f32 = 24.;
/// The pin button's part of a card's text area, with a gap before it.
const PIN_ROOM: f32 = PIN_W + 4.;
/// The place of a badge at the end of a two-line card: "99 %" and a gap.
const BADGE_ROOM: f32 = 32.;
/// Pointer travel before a press on a row becomes a drag.
const DRAG_THRESHOLD: f32 = 4.;
pub const MENU_WIDTH: f32 = 200.;

fn card_h(style: ServerListStyle) -> f32 {
    match style {
        ServerListStyle::Detailed => CARD_H,
        ServerListStyle::Compact => COMPACT_CARD_H,
    }
}

/// A card plus the gap below it: one slot of the list.
pub fn row_h(style: ServerListStyle) -> f32 {
    card_h(style) + CARD_GAP
}

/// The sidebar's own state.
#[derive(Default)]
pub struct ServerList {
    pub search: TextEdit,
    focused: bool,
    /// The pointer is over the list.
    over: bool,
    /// The servers in Open since the pointer came over the list. Until it
    /// leaves, a server that opens or closes keeps its place, so that no row
    /// moves under a click. `None` follows the connections.
    held: Option<Vec<String>>,
    /// How far the list is scrolled.
    scroll: f32,
    /// Activity that a development hook shows, by server.
    preview: HashMap<String, ServerActivity>,
}

/// The servers that the search leaves, in the groups of the list. Each group
/// keeps the saved order.
#[derive(Default)]
pub struct Groups<'a> {
    pub open: Vec<&'a Server>,
    pub pinned: Vec<&'a Server>,
    pub others: Vec<&'a Server>,
}

impl<'a> Groups<'a> {
    pub fn iter(&self) -> impl Iterator<Item = &'a Server> {
        [&self.open, &self.pinned, &self.others]
            .into_iter()
            .flatten()
            .copied()
    }

    fn ids(&self) -> [Vec<&'a str>; 3] {
        [&self.open, &self.pinned, &self.others]
            .map(|group| group.iter().map(|server| server.id.as_str()).collect())
    }
}

/// Connected, or on its way in or out.
fn is_open(connection: Option<&Connection>) -> bool {
    !matches!(connection, None | Some(Connection::Error(_)))
}

impl Workspace {
    /// What the sidebar lists, from top to bottom.
    pub fn server_groups(&self) -> Groups<'_> {
        let query = ServerQuery::new(&self.server_list.search.text);
        let mut groups = Groups::default();
        for server in self.servers.iter().filter(|server| query.matches(server)) {
            if self.in_open(&server.id) {
                groups.open.push(server);
            } else if server.pinned {
                groups.pinned.push(server);
            } else {
                groups.others.push(server);
            }
        }
        groups
    }

    fn in_open(&self, id: &str) -> bool {
        match &self.server_list.held {
            Some(held) => held.iter().any(|open| open == id),
            None => is_open(self.connections.get(id)),
        }
    }

    /// The `VELA_DEV_SERVER_*` states of the list.
    pub fn preview_server_list(&mut self) {
        if let Some(text) = dev::server_search() {
            self.server_list.search.replace_text(&text);
            self.server_list.search.focused = true;
        }
        for (name, activity) in dev::server_activity() {
            if let Some(id) = self.find(&name) {
                self.server_list.preview.insert(id, activity);
            }
        }
    }

    /// Moves what has opened or closed to its group now.
    fn regroup_servers(&mut self) {
        self.server_list.held = self.server_list.over.then(|| {
            self.servers
                .iter()
                .filter(|server| is_open(self.connections.get(&server.id)))
                .map(|server| server.id.clone())
                .collect()
        });
    }

    fn pointer_over_servers(&mut self, over: bool) {
        self.server_list.over = over;
        self.regroup_servers();
    }

    /// Whether the user can move a server's row: not in Open, whose rows are
    /// only visiting, nor among the results of a search.
    pub fn can_reorder(&self, id: &str) -> bool {
        self.server_list.search.text.trim().is_empty() && !self.in_open(id)
    }

    /// Goes to a server and opens it, as Return on its row does. Ends the
    /// search.
    pub fn go_to_server(&mut self, id: &str, tx: &mut Tx) {
        self.clear_server_search();
        self.select(id);
        // Until it connects; an open one gives the focus to its session.
        tx.focus(select_key(id), false);
        self.focus_session(tx);
        self.connect(id, tx);
        self.regroup_servers();
        tx.scroll_into_view_in(LIST_KEY, row_key(id));
    }

    /// The search has the focus: a server that connects meanwhile must not take
    /// what the user types.
    pub fn searching_servers(&self) -> bool {
        self.server_list.focused
    }

    fn clear_server_search(&mut self) {
        let focused = self.server_list.search.focused;
        self.server_list.search = TextEdit::default();
        self.server_list.search.focused = focused;
    }

    /// The arrows, Home and End on the rows, or in the search for `None`. They
    /// select as they move; Up from the first row reaches the search.
    fn move_in_servers(&mut self, from: Option<&str>, key: &Key, tx: &mut Tx) -> bool {
        let groups = self.server_groups();
        let rows: Vec<&str> = groups.iter().map(|server| server.id.as_str()).collect();
        let current = from.and_then(|from| rows.iter().position(|id| *id == from));
        let last = rows.len().saturating_sub(1);
        let next = match (key, current) {
            (Key::Down, None) | (Key::Home, Some(_)) => 0,
            (Key::Down, Some(index)) => (index + 1).min(last),
            (Key::Up, Some(0)) => {
                tx.focus(SEARCH, true);
                return true;
            }
            (Key::Up, Some(index)) => index - 1,
            (Key::End, Some(_)) => last,
            _ => return false,
        };
        let Some(id) = rows.get(next).map(|id| (*id).to_owned()) else {
            return false;
        };
        self.select(&id);
        tx.focus(select_key(&id), true);
        tx.scroll_into_view_in(LIST_KEY, row_key(&id));
        true
    }
}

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
#[derive(Debug, Default, PartialEq)]
pub struct Layout<'a> {
    pub rows: Vec<(&'a str, f32)>,
    /// The headers of Open, Pinned and Servers.
    pub headers: [Option<f32>; 3],
    /// Drop zones of empty groups, pinned first, with whether the target is there.
    pub zones: [Option<(f32, bool)>; 2],
    pub height: f32,
}

impl Layout<'_> {
    pub fn row_y(&self, id: &str) -> Option<f32> {
        self.rows
            .iter()
            .find(|(row, _)| *row == id)
            .map(|(_, y)| *y)
    }
}

/// Lays out the groups Open, Pinned and Servers with rows `row_h` high. While
/// `drag` is set, its server is left out and an empty slot is opened at its
/// target.
pub fn layout<'a>(
    groups: &[Vec<&'a str>; 3],
    drag: Option<(&str, Target)>,
    row_h: f32,
) -> Layout<'a> {
    let dragged = drag.map(|(id, _)| id);
    let mut layout = Layout::default();
    let mut y = 0.;
    for (group, ids) in groups.iter().enumerate() {
        // The heading is the zone of a missing Pinned. Servers gets one below.
        if ids.is_empty() && (drag.is_none() || group < 2) {
            continue;
        }
        if y > 0. {
            y += GROUP_GAP;
        }
        layout.headers[group] = Some(y);
        y += HEADER_H;
        let slot = drag
            .filter(|(_, target)| group == 2 - usize::from(target.pinned))
            .map(|(_, target)| target.index);
        let mut count = 0;
        for id in ids.iter().filter(|id| Some(**id) != dragged) {
            let shift = usize::from(slot.is_some_and(|slot| count >= slot));
            layout.rows.push((id, y + (count + shift) as f32 * row_h));
            count += 1;
        }
        if count == 0 {
            // An empty group shows a drop zone the size of one row.
            layout.zones[group - 1] = Some((y, slot.is_some()));
            y += row_h;
        } else {
            y += (count + usize::from(slot.is_some())) as f32 * row_h;
        }
    }
    layout.height = y + LIST_END;
    layout
}

/// The servers of each group around a dragged one, which is not counted.
#[derive(Clone, Copy, Debug)]
pub struct Counts {
    pub open: usize,
    pub pinned: usize,
    pub others: usize,
    /// Pinned is in the list, if only for the dragged server.
    pub grouped: bool,
}

/// The slot under a dragged card. `current` is the target shown now, `centre` is
/// the card centre and `pointer` the cursor, both in list coordinates.
/// `over_heading` tells that the cursor is above the list.
///
/// The group boundary is read from the layout as shown, where the open slot
/// of `current` makes its group one row taller. A card therefore has to cross
/// the boundary to leave a group and cross it back to return.
///
/// Within a group the card keeps its slot until its centre is [`SLOT_HOLD`]
/// past the edge, so a pointer resting there doesn't switch back and forth.
///
/// Without a pinned group in the list, the cursor above the list means the
/// heading, which turns into the drop zone while dragging.
pub fn target_for(
    counts: Counts,
    current: Target,
    over_heading: bool,
    centre: f32,
    row_h: f32,
) -> Target {
    let target = |pinned: bool, top: f32, len: usize| {
        let y = centre - top;
        let held = current.index as f32 * row_h;
        let index = if current.pinned == pinned
            && (held - SLOT_HOLD..held + row_h + SLOT_HOLD).contains(&y)
        {
            current.index
        } else {
            (y / row_h).floor().max(0.) as usize
        };
        Target {
            pinned,
            index: index.min(len),
        }
    };
    let open = if counts.open == 0 {
        0.
    } else {
        HEADER_H + counts.open as f32 * row_h + GROUP_GAP
    };
    let first = open + HEADER_H;
    if !counts.grouped {
        return if over_heading {
            Target {
                pinned: true,
                index: 0,
            }
        } else {
            target(false, first, counts.others)
        };
    }
    let pinned_rows = (counts.pinned + usize::from(current.pinned)).max(1);
    let pinned_end = first + pinned_rows as f32 * row_h;
    if centre < pinned_end + (GROUP_GAP + HEADER_H) / 2. {
        target(true, first, counts.pinned)
    } else {
        target(false, pinned_end + GROUP_GAP + HEADER_H, counts.others)
    }
}

/// The top of the dragged card, kept inside the list.
pub fn card_top(reorder: &ServerReorder, height: f32, row_h: f32) -> f32 {
    (reorder.pointer_y - reorder.grab_offset_y).clamp(0., (height - LIST_END - row_h).max(0.))
}

/// The top of a server's row in the list as it rests.
fn row_top(ws: &Workspace, id: &str) -> Option<f32> {
    layout(
        &ws.server_groups().ids(),
        None,
        row_h(ws.settings.server_list),
    )
    .row_y(id)
}

/// The centre of a server's row below the title bar, for development hooks.
pub fn row_centre(ws: &Workspace, id: &str) -> Option<(f32, f32)> {
    let y = row_top(ws, id)?;
    let card = card_h(ws.settings.server_list);
    Some((WIDTH / 2., LIST_TOP + y + card / 2.))
}

// ----- Reordering -----

impl Workspace {
    /// Starts moving a card. `grab_offset_y` is the cursor y within the card.
    pub fn begin_reorder(&mut self, id: &str, grab_offset_y: f32) {
        if !self.can_reorder(id) {
            return;
        }
        let Some(y) = row_top(self, id) else {
            return;
        };
        let groups = self.server_groups();
        let position = |group: &[&Server]| group.iter().position(|server| server.id == id);
        let pinned = position(&groups.pinned);
        let target = Target {
            pinned: pinned.is_some(),
            index: pinned.or_else(|| position(&groups.others)).unwrap_or(0),
        };
        self.row_menu = None;
        self.reorder = Some(ServerReorder {
            id: id.to_owned(),
            grab_offset_y,
            pointer_y: y + grab_offset_y,
            target,
            held: false,
        });
    }

    /// Follows the cursor, `pointer_y` being its y within the list content.
    pub fn reorder_move(&mut self, pointer_y: f32) {
        let Some(mut reorder) = self.reorder.take() else {
            return;
        };
        let row_h = row_h(self.settings.server_list);
        let groups = self.server_groups();
        let others = |group: &[&Server]| {
            group
                .iter()
                .filter(|server| server.id != reorder.id)
                .count()
        };
        let counts = Counts {
            open: groups.open.len(),
            pinned: others(&groups.pinned),
            others: others(&groups.others),
            grouped: !groups.pinned.is_empty(),
        };
        let over_heading = pointer_y < self.server_list.scroll;
        let centre = pointer_y - reorder.grab_offset_y + row_h / 2.;
        // Moving to another group changes the layout the card is measured against,
        // so repeat until the slot agrees with the layout it produces.
        for _ in 0..3 {
            let target = target_for(counts, reorder.target, over_heading, centre, row_h);
            if target == reorder.target {
                break;
            }
            reorder.target = target;
        }
        reorder.pointer_y = pointer_y;
        self.reorder = Some(reorder);
    }

    /// Ends the drag. A drop moves the card to its target and saves; either
    /// way the card springs from where it was let go to its slot.
    pub fn finish_reorder(&mut self, drop: bool) {
        let Some(reorder) = self.reorder.take() else {
            return;
        };
        if drop {
            let groups = self.server_groups();
            let group = if reorder.target.pinned {
                groups.pinned
            } else {
                groups.others
            };
            let before = group
                .into_iter()
                .filter(|server| server.id != reorder.id)
                .nth(reorder.target.index)
                .map(|server| server.id.clone());
            self.drop_server(&reorder.id, reorder.target.pinned, before.as_deref());
        }
    }

    /// Moves a server's row one place up or down in its group.
    pub fn nudge_server(&mut self, id: &str, down: bool, tx: &mut Tx) {
        if !self.can_reorder(id) {
            return;
        }
        let groups = self.server_groups();
        let pinned = groups.pinned.iter().any(|server| server.id == id);
        let group = if pinned { groups.pinned } else { groups.others };
        let Some(index) = group.iter().position(|server| server.id == id) else {
            return;
        };
        let before = if down {
            let Some(next) = group.get(index + 1) else {
                return;
            };
            // Right after the next row, whatever is in Open meanwhile.
            self.servers
                .iter()
                .skip_while(|server| server.id != next.id)
                .skip(1)
                .find(|server| server.pinned == pinned)
        } else {
            let Some(previous) = index.checked_sub(1) else {
                return;
            };
            Some(group[previous])
        };
        let before = before.map(|server| server.id.clone());
        self.drop_server(id, pinned, before.as_deref());
        tx.scroll_into_view_in(LIST_KEY, row_key(id));
    }

    /// Development hook: shows a card dragged `dy` px from its slot and holds it.
    pub fn hold_reorder(&mut self, id: &str, dy: f32) {
        self.begin_reorder(id, row_h(self.settings.server_list) / 2.);
        if let Some(reorder) = &mut self.reorder {
            reorder.held = true;
            let pointer = reorder.pointer_y + dy;
            self.reorder_move(pointer);
        }
    }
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

pub const SEARCH: &str = "sidebar/search";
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

/// The search and the add button, or what a dragged card is dropped on to be
/// the first pinned one.
fn heading(ws: &Workspace, pin_zone: Option<bool>, t: &Theme) -> El {
    let heading = row()
        .key("sidebar/heading")
        .child_exit(Transition::none())
        .items_center()
        .gap(8.)
        .h(32.);
    if let Some(active) = pin_zone {
        return heading.child(
            drop_zone("Drop here to pin", active, t)
                .key("sidebar/heading-zone")
                .w_full()
                .h_full(),
        );
    }
    let list = &ws.server_list;
    let field = text_input::field(
        SEARCH,
        "Find Server",
        &list.search,
        "Find Server",
        false,
        list.focused,
        t,
    )
    .w_full()
    .pl(30.)
    .pr(26.)
    .edits(|s: &mut App| Some(&mut s.ws.server_list.search))
    .on_focus_change(|s: &mut App, focused, _: &mut Tx| s.ws.server_list.focused = focused)
    // The rows left are found where they are, not on their way there.
    .on_input_change(|_: &mut App, tx: &mut Tx| {
        tx.scroll_to_instant(LIST_KEY, 0., 0.);
        tx.instant();
    })
    .on_input_key(search_key);
    let mut search = el()
        .key("sidebar/search-field")
        .child_exit(Transition::none())
        .grow(1.)
        .shrink()
        .min_w(0.)
        .child(field)
        .child(
            el().absolute(9., 8.)
                .inert()
                .child(sized(IconName::Search, 14.).color(t.secondary_text)),
        );
    if !list.search.text.is_empty() {
        search = search.child(
            button::ghost(
                row()
                    .key("sidebar/clear-search")
                    .role("button")
                    .label("Clear Search")
                    .help("Clear Search")
                    .pin(None, Some(5.), Some(5.), None)
                    .size(20., 20.)
                    .center()
                    .radius(5.),
                t,
            )
            .child(sized(IconName::Close, 12.).color(t.secondary_text))
            .on_press(|s: &mut App, tx: &mut Tx| {
                s.ws.clear_server_search();
                tx.focus(SEARCH, false);
                tx.instant();
            }),
        );
    }
    heading.child(search).child(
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
    )
}

/// Return opens the first result. Escape empties the search, and leaves the
/// field when there is none.
fn search_key(s: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    match event.key {
        Key::Enter => {
            if s.ws.server_list.search.text.trim().is_empty() {
                return true;
            }
            let first = s.ws.server_groups().iter().next().map(|s| s.id.clone());
            if let Some(id) = first {
                s.ws.go_to_server(&id, tx);
            }
            true
        }
        Key::Down => {
            s.ws.move_in_servers(None, &Key::Down, tx);
            true
        }
        Key::Escape if !s.ws.server_list.search.text.is_empty() => {
            s.ws.clear_server_search();
            tx.instant();
            true
        }
        _ => false,
    }
}

fn body(ws: &Workspace, t: &Theme) -> El {
    let reorder = ws.reorder.as_ref();
    let groups = ws.server_groups();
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
        .gap(8.);
    if ws.dir.is_none() && ws.servers.is_empty() {
        return sidebar;
    }
    let pin_zone = reorder
        .filter(|_| groups.pinned.is_empty())
        .map(|reorder| reorder.target.pinned);
    let sidebar = sidebar.child(heading(ws, pin_zone, t));
    if ws.servers.is_empty() {
        return sidebar
            .child(
                col()
                    .key("sidebar/empty")
                    .items_start()
                    .gap(8.)
                    .px(8.)
                    .py(4.)
                    .child(text("No servers").font(type_::BODY).color(t.secondary_text))
                    .child(
                        button("sidebar/add-first", "Add Server", Variant::Secondary, t)
                            .on_press(|s: &mut App, tx: &mut Tx| s.ws.open_form(None, tx)),
                    ),
            )
            .child(el().key("sidebar/space").grow(1.))
            .child(footer(ws, t));
    }

    let style = ws.settings.server_list;
    let row_h = row_h(style);
    let drag = reorder.map(|reorder| (reorder.id.as_str(), reorder.target));
    let positions = layout(&groups.ids(), drag, row_h);
    let mut content = el()
        .key("sidebar/content")
        .child_exit(Transition::none())
        .w_full()
        .h(positions.height);
    for (label, y) in ["Open", "Pinned", "Servers"]
        .into_iter()
        .zip(positions.headers)
    {
        content = content.children(y.map(|y| group_header(label, y, t)));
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
                .h(card_h(style)),
        );
    }
    // What Return opens from the search.
    let first = (ws.server_list.focused && !ws.server_list.search.text.trim().is_empty())
        .then(|| positions.rows.first().map(|(id, _)| *id))
        .flatten();
    let dragged = drag.map(|(id, _)| id);
    let still = groups.iter().filter(|server| Some(&*server.id) != dragged);
    for (server, (id, y)) in still.zip(&positions.rows) {
        content = content.child(server_row(server, *y, false, first == Some(*id), ws, t));
    }
    // The dragged card stays the same element, so the gesture keeps running,
    // and follows the pointer above the others.
    if let Some(reorder) = reorder
        && let Some(server) = ws.servers.iter().find(|server| server.id == reorder.id)
    {
        let y = card_top(reorder, positions.height, row_h);
        content = content.child(server_row(server, y, true, false, ws, t));
    }
    if positions.rows.is_empty() && reorder.is_none() {
        content = content.child(
            text("No matching servers")
                .key("sidebar/no-match")
                .font(type_::META)
                .color(t.secondary_text)
                .absolute(8., 4.),
        );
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
                .on_scroll_offset_state(|s: &mut App, at: ScrollPos, tx: &mut Tx| {
                    s.ws.server_list.scroll = at.offset[1];
                    tx.live_only();
                })
                .on_hover_change(|s: &mut App, over, tx: &mut Tx| {
                    s.ws.pointer_over_servers(over);
                    tx.animated();
                })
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

/// Moves with the cards around it.
fn group_header(label: &'static str, y: f32, t: &Theme) -> El {
    row()
        .key(format!("sidebar/header/{label}"))
        .frame_motion(motion::reorder_spring())
        .absolute(0., y)
        .w_full()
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

/// What a row says about its server's work: the most pressing thing only.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Badge {
    Failed(usize),
    Running(f32),
    Unuploaded(usize),
}

impl Badge {
    fn of(activity: ServerActivity) -> Option<Self> {
        if activity.failed > 0 {
            Some(Self::Failed(activity.failed))
        } else if let Some(done) = activity.running {
            Some(Self::Running(done))
        } else {
            (activity.unuploaded > 0).then_some(Self::Unuploaded(activity.unuploaded))
        }
    }

    /// Never "100 %": it is still running.
    fn percent(done: f32) -> u8 {
        (done * 100.).clamp(0., 99.) as u8
    }

    fn label(self) -> String {
        match self {
            Self::Failed(1) => "1 transfer failed".into(),
            Self::Failed(count) => format!("{count} transfers failed"),
            Self::Running(done) => format!("Transferring · {} %", Self::percent(done)),
            Self::Unuploaded(1) => "1 edited file isn't uploaded".into(),
            Self::Unuploaded(count) => format!("{count} edited files aren't uploaded"),
        }
    }

    fn view(self, t: &Theme) -> El {
        match self {
            Self::Failed(_) => sized(IconName::Error, 14.).color(t.danger),
            Self::Running(done) => text(format!("{} %", Self::percent(done)))
                .font(type_::META)
                .color(t.secondary_text)
                .a11y_hidden(),
            Self::Unuploaded(_) => sized(IconName::Warning, 14.).color(t.warning),
        }
    }
}

fn name(server: &Server, t: &Theme) -> El {
    text(server.display_name())
        .font(type_::BODY_MEDIUM)
        .color(t.text)
        .shrink()
        .truncate()
        .a11y_hidden()
}

/// Line 1: the server's icon and name. Line 2: the status dot, centred
/// under the icon, and `user@host`. Both end before the pin button whether it
/// shows or not, so they keep their place when it appears.
fn detailed(server: &Server, connection: Option<&Connection>, badge: bool, t: &Theme) -> El {
    let (_, color) = status(connection, t);
    let pulse = matches!(connection, Some(Connection::Connecting { .. }));
    col()
        .grow(1.)
        .shrink()
        .min_w(0.)
        .pr(PIN_ROOM + if badge { BADGE_ROOM } else { 0. })
        .child(
            row()
                .items_center()
                .gap(8.)
                .child(server_icons::view(server.icon.as_deref(), 16.).color(t.text))
                .child(name(server, t)),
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

/// One line: the icon and the name, and at the end the badge and the dot of a
/// server that is open or failed to.
fn compact(
    server: &Server,
    connection: Option<&Connection>,
    badge: Option<Badge>,
    t: &Theme,
) -> El {
    let (_, color) = status(connection, t);
    let pulse = matches!(connection, Some(Connection::Connecting { .. }));
    row()
        .grow(1.)
        .shrink()
        .min_w(0.)
        .items_center()
        .gap(8.)
        .child(server_icons::view(server.icon.as_deref(), 16.).color(t.text))
        .child(
            row()
                .key("name")
                .grow(1.)
                .shrink()
                .min_w(0.)
                .child(name(server, t)),
        )
        .children(badge.map(|badge| badge.view(t).key("badge")))
        .children(connection.map(|_| status_dot(color, pulse).key("dot")))
}

/// The row's tooltip: what it cuts or leaves out.
fn tooltip(server: &Server, badge: Option<Badge>, style: ServerListStyle) -> Option<String> {
    let endpoint = format!("{}@{}", server.user, server.host);
    // Without the card's padding, the icon and its gap.
    let mut room = WIDTH - 24. - 16. - 24.;
    if style == ServerListStyle::Detailed {
        room -= PIN_ROOM;
    }
    if badge.is_some() {
        room -= BADGE_ROOM;
    }
    // No character is wider than its size: a short text needs no measuring.
    let cut = |text: &str, size: f32| {
        text.chars().count() as f32 * size > room && label_width(text, size) > room
    };
    let lines: Vec<String> = [
        cut(server.display_name(), 13.).then(|| server.display_name().to_owned()),
        (style == ServerListStyle::Compact || cut(&endpoint, 12.)).then_some(endpoint),
        badge.map(Badge::label),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// The keys of a focused row.
fn row_keys(id: String) -> impl Fn(&mut App, &KeyEvent, &mut Tx) -> bool + 'static {
    move |s: &mut App, event: &KeyEvent, tx: &mut Tx| {
        match &event.key {
            Key::Up | Key::Down if event.mods.alt => {
                s.ws.nudge_server(&id, event.key == Key::Down, tx);
            }
            Key::Enter => s.ws.go_to_server(&id, tx),
            Key::Text(text) if text == " " => s.ws.go_to_server(&id, tx),
            Key::Escape if !s.ws.server_list.search.text.is_empty() && s.ws.row_menu.is_none() => {
                s.ws.clear_server_search();
                tx.focus(SEARCH, true);
                tx.instant();
            }
            key => return s.ws.move_in_servers(Some(&id), key, tx),
        }
        true
    }
}

fn server_row(server: &Server, y: f32, floating: bool, hit: bool, ws: &Workspace, t: &Theme) -> El {
    let id = server.id.clone();
    let style = ws.settings.server_list;
    let selected = ws.selected.as_deref() == Some(id.as_str());
    let menu_open = ws.row_menu.as_ref().is_some_and(|menu| menu.id == id);
    let connection = ws.connections.get(&id);
    let (status_label, _) = status(connection, t);
    let preview = ws.server_list.preview.get(&id).copied();
    let badge = Badge::of(preview.unwrap_or_else(|| server_activity(ws, &id)));
    let mut label = format!(
        "{}, {}@{}, {status_label}",
        server.display_name(),
        server.user,
        server.host
    );
    if let Some(badge) = badge {
        label.push_str(", ");
        label.push_str(&badge.label());
    }

    let select = {
        let id = id.clone();
        move |s: &mut App, tx: &mut Tx| s.ws.select_session(&id, tx)
    };
    let open = {
        let id = id.clone();
        move |s: &mut App, tx: &mut Tx| s.ws.connect(&id, tx)
    };
    let menu = {
        let id = id.clone();
        move |s: &mut App, press: PointerPress, tx: &mut Tx| {
            s.ws.open_row_menu(&id, press.x, press.y, tx);
        }
    };
    let mut area = row()
        .key(select_key(&id))
        .role("button")
        .label(label)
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
        .child(match style {
            ServerListStyle::Detailed => detailed(server, connection, badge.is_some(), t),
            ServerListStyle::Compact => compact(server, connection, badge, t),
        })
        .on_key(row_keys(id.clone()))
        .on_press(select)
        .on_double_press(open)
        .on_secondary_press(menu);
    if floating || ws.can_reorder(&id) {
        area = area.on_drag(row_drag(id.clone()));
    }
    if let Some(help) = tooltip(server, badge, style).filter(|_| !floating) {
        area = area.help(help);
    }
    if floating {
        // The card that follows the pointer while a drag is in progress. It
        // stays the same element so the gesture keeps running.
        area = area.fill(t.raised).shadow(4., 12., t.overlay);
    } else if !selected {
        area = area.hover_fill(t.hover);
    }
    let mut card = row()
        .key(format!("{}/card", row_key(&id)))
        .hover_group()
        .w_full()
        .h(card_h(style))
        .items_center()
        .radius(6.)
        .child(area);
    if style == ServerListStyle::Detailed {
        let end = if badge.is_some() { BADGE_ROOM } else { 0. };
        card = card
            .child(pin_button(server, floating, selected || menu_open, end, t))
            .children(badge.map(|badge| {
                row()
                    .key(format!("{}/badge", row_key(&id)))
                    .absolute(WIDTH - 24. - 8. - BADGE_ROOM, 0.)
                    .size(BADGE_ROOM, CARD_H)
                    .items_center()
                    .justify_end()
                    .inert()
                    .child(badge.view(t))
            }));
    }
    if selected && !floating {
        card = card.fill(t.selection);
    } else if menu_open || hit {
        card = card.fill(t.hover);
    }
    let row = el()
        .key(row_key(&id))
        .absolute(0., y)
        .w_full()
        .h(row_h(style))
        .pb(CARD_GAP)
        .child(card);
    if floating {
        row.frame_motion(Anim::INSTANT).raise()
    } else {
        row.frame_motion(motion::reorder_spring())
    }
}

/// `end` px before the end of a two-line card.
fn pin_button(server: &Server, floating: bool, shown: bool, end: f32, t: &Theme) -> El {
    let label = if server.pinned { "Unpin" } else { "Pin" };
    let id = server.id.clone();
    let button = row()
        .key(pin_key(&server.id))
        .role("button")
        .label(label)
        .help(label)
        .absolute(WIDTH - 24. - PIN_W - 6. - end, (CARD_H - 28.) / 2.)
        .size(PIN_W, 28.)
        .items_center()
        .justify_center()
        .radius(6.)
        .border(1., Color::TRANSPARENT);
    let button = button::ghost(button, t)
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
        .on_press(move |s: &mut App, _: &mut Tx| s.ws.toggle_pin(&id));
    if floating {
        button.opacity(0.)
    } else if shown {
        button.focusable(true)
    } else {
        button.group_opacity(0., 1.)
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
            let top = row_top(&s.ws, &id).unwrap_or(0.);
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
                && drag.data + drag.dy >= s.ws.server_list.scroll - (LIST_TOP - 12.);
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

    /// Both row heights.
    const ROWS: [f32; 2] = [CARD_H + CARD_GAP, COMPACT_CARD_H + CARD_GAP];

    fn target(pinned: bool, index: usize) -> Target {
        Target { pinned, index }
    }

    fn lay<'a>(
        open: &[&'a str],
        pinned: &[&'a str],
        others: &[&'a str],
        drag: Option<(&str, Target)>,
        row_h: f32,
    ) -> Layout<'a> {
        layout(
            &[open.to_vec(), pinned.to_vec(), others.to_vec()],
            drag,
            row_h,
        )
    }

    fn counts(open: usize, pinned: usize, others: usize) -> Counts {
        Counts {
            open,
            pinned,
            others,
            grouped: true,
        }
    }

    #[test]
    fn only_groups_with_servers_have_a_header() {
        for h in ROWS {
            let one = lay(&[], &[], &["a", "b"], None, h);
            assert_eq!(one.rows, [("a", HEADER_H), ("b", HEADER_H + h)]);
            assert_eq!(one.headers, [None, None, Some(0.)]);
            assert_eq!(one.height, HEADER_H + 2. * h + LIST_END);

            let all = lay(&["o"], &["p", "q"], &["a"], None, h);
            let pinned = HEADER_H + h + GROUP_GAP;
            let others = pinned + HEADER_H + 2. * h + GROUP_GAP;
            assert_eq!(all.headers, [Some(0.), Some(pinned), Some(others)]);
            assert_eq!(all.row_y("q"), Some(pinned + HEADER_H + h));
            assert_eq!(all.row_y("a"), Some(others + HEADER_H));
        }
    }

    #[test]
    fn dragging_opens_a_gap_and_closes_the_origin() {
        for h in ROWS {
            let pinned = ["a", "b", "c"];
            // Dragging "b" to the front of its group. The group still has
            // three slots, so what is below stays put.
            let still = lay(&["o"], &pinned, &["u"], None, h);
            let moved = lay(&["o"], &pinned, &["u"], Some(("b", target(true, 0))), h);
            assert_eq!(moved.row_y("b"), None);
            assert_eq!(moved.row_y("a"), still.row_y("b"));
            assert_eq!(moved.row_y("c"), still.row_y("c"));
            assert_eq!(moved.row_y("u"), still.row_y("u"));
            // Into the other group: rows of both move, those in Open don't.
            let moved = lay(&["o"], &pinned, &["u"], Some(("b", target(false, 0))), h);
            assert_eq!(moved.row_y("o"), still.row_y("o"));
            assert_eq!(moved.row_y("c"), still.row_y("b"));
            assert_eq!(moved.row_y("u"), still.row_y("u"));
        }
    }

    #[test]
    fn empty_groups_show_a_zone_as_one_slot() {
        let h = ROWS[0];
        let servers = HEADER_H + 2. * h + GROUP_GAP + HEADER_H;
        // The only unpinned server leaves its group.
        let left = lay(&[], &["a"], &["u"], Some(("u", target(true, 1))), h);
        assert_eq!(left.zones, [None, Some((servers, false))]);
        // Without unpinned servers a pinned one finds the group there too.
        let none = lay(&[], &["a", "b"], &[], Some(("a", target(true, 0))), h);
        assert_eq!(none.zones, [None, Some((servers, false))]);
        // Dropping it back highlights the zone.
        let back = lay(&[], &["a"], &["u"], Some(("u", target(false, 0))), h);
        assert_eq!(back.zones[1].map(|(_, active)| active), Some(true));
        // The only pinned server leaves: its slot becomes a zone of the same height.
        let left = lay(&[], &["p"], &["u"], Some(("p", target(false, 1))), h);
        assert_eq!(left.zones[0], Some((HEADER_H, false)));
        assert_eq!(left.row_y("u"), Some(servers - h));
        // No pinned group at all: the heading is the zone.
        let heading = lay(&["o"], &[], &["u", "v"], Some(("u", target(true, 0))), h);
        assert_eq!(heading.headers[1], None);
        assert_eq!(heading.zones, [None, None]);
    }

    #[test]
    fn target_follows_the_card_centre_within_a_group() {
        // Four other pinned servers; the dragged card was in slot `from`. The
        // centre is `rows` below the top of the group.
        for (from, rows, slot) in [
            (0, 0., 0),
            (0, 0.99, 0),
            (0, 1., 0),
            (0, 1.2, 1),
            (0, 2.5, 2),
            (0, 3.8, 3),
            // Past the last row it is the end of the group.
            (0, 4.2, 4),
            (0, 4.9, 4),
            // Above the header it is the first slot.
            (0, -2., 0),
            // The second card moved by 0, 0.4, 0.7, 1.4 and 1.7 rows: the last
            // one skips two slots.
            (1, 1.5, 1),
            (1, 1.9, 1),
            (1, 2.2, 2),
            (1, 2.9, 2),
            (1, 3.2, 3),
        ] {
            for h in ROWS {
                for open in [0, 2] {
                    let above = if open == 0 {
                        0.
                    } else {
                        HEADER_H + 2. * h + GROUP_GAP
                    };
                    let centre = above + HEADER_H + rows * h;
                    let got = target_for(counts(open, 4, 2), target(true, from), false, centre, h);
                    assert_eq!(got, target(true, slot), "slot {from}, {rows} rows of {h}");
                }
            }
        }
    }

    #[test]
    fn a_card_resting_on_an_edge_keeps_its_slot() {
        for h in ROWS {
            let edge = HEADER_H + 2. * h;
            let at = |current, y| target_for(counts(0, 4, 2), current, false, edge + y, h);
            for start in [1, 2] {
                let mut current = target(true, start);
                for jitter in [1., -1., 2., -3., 3., -2.] {
                    current = at(current, jitter);
                    assert_eq!(current, target(true, start), "jitter {jitter}");
                }
            }
            assert_eq!(at(target(true, 1), 5.).index, 2);
            assert_eq!(at(target(true, 2), -5.).index, 1);
        }
    }

    #[test]
    fn crossing_between_the_groups_switches_the_group() {
        for h in ROWS {
            // Pinned [a, b, c] and unpinned [x, y, z] besides the dragged one.
            let at = |current, centre| target_for(counts(0, 3, 3), current, false, centre, h);
            let middle = (GROUP_GAP + HEADER_H) / 2.;
            let leaving = HEADER_H + 4. * h + middle;
            assert_eq!(at(target(true, 3), leaving - 0.5), target(true, 3));
            assert_eq!(at(target(true, 3), leaving + 0.5), target(false, 0));
            // Once in the other group its slot is open there, so the boundary
            // has moved up.
            let returning = HEADER_H + 3. * h + middle;
            assert_eq!(at(target(false, 0), returning + 0.5), target(false, 0));
            assert_eq!(at(target(false, 0), returning - 0.5), target(true, 3));
            let others = HEADER_H + 3. * h + GROUP_GAP + HEADER_H;
            assert_eq!(at(target(false, 0), others + 1.5 * h), target(false, 1));
            assert_eq!(at(target(false, 0), others + 40. * h), target(false, 3));
        }
    }

    #[test]
    fn without_pinned_servers_the_heading_is_the_pinned_zone() {
        let h = ROWS[0];
        let counts = Counts {
            grouped: false,
            ..counts(1, 0, 3)
        };
        let top = HEADER_H + h + GROUP_GAP + HEADER_H;
        let at =
            |over_heading, centre| target_for(counts, target(false, 0), over_heading, centre, h);
        assert_eq!(at(true, 20.), target(true, 0));
        assert_eq!(at(false, 20.), target(false, 0));
        assert_eq!(at(false, top + 1.5 * h), target(false, 1));
        assert_eq!(at(false, top + 9. * h), target(false, 3));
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
        let h = ROWS[0];
        let height = 4. * h + LIST_END;
        assert_eq!(card_top(&reorder(-50.), height, h), 0.);
        assert_eq!(card_top(&reorder(60.), height, h), 50.);
        assert_eq!(card_top(&reorder(900.), height, h), 3. * h);
    }

    #[test]
    fn a_row_shows_the_most_pressing_activity() {
        let of = |failed, running, unuploaded| {
            Badge::of(ServerActivity {
                running,
                failed,
                unuploaded,
            })
        };
        assert_eq!(of(0, None, 0), None);
        assert_eq!(of(2, Some(0.5), 1), Some(Badge::Failed(2)));
        assert_eq!(of(0, Some(0.5), 1), Some(Badge::Running(0.5)));
        assert_eq!(of(0, None, 1), Some(Badge::Unuploaded(1)));
        assert_eq!(Badge::percent(0.999), 99);
    }
}
