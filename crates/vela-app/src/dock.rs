//! The dock at the bottom of a page: a strip that always shows, with the
//! server's terminal tabs, what is running or needs attention on any server and
//! the way into Activity. Under it goes the active terminal, in the Both and
//! Terminal views, or Activity while it is open. The Terminal view leaves the
//! whole page to the dock.

use rune::{Color, Cursor, El, Phase, Transition, Tx, col, el, row, text};
use vela_core::{settings::FilesSettings, transfer::Direction};

use crate::{
    App,
    components::{
        button::{self, Variant, small_button, small_icon_text_button},
        motion,
        session_switch::SessionView,
    },
    files::{
        edits, layout,
        queue::{Retry, Row},
    },
    icons::{IconName, sized},
    terminal::{Terminals, tabs},
    theme::{Theme, type_},
    workspace::{Connection, Workspace},
};

pub const STRIP_HEIGHT: f32 = 30.;
/// Room for an icon, the first letters and the buttons of the strip's message.
const NOTE_MIN: f32 = 200.;
/// Windows up to this wide have no room for a transfer's route in the strip.
const NARROW: f32 = 736.;
/// What the dock leaves for the header and the files above it.
const FILES_ROOM: f32 = 300.;
pub const TOGGLE: &str = "toggle-activity";
pub const PANEL: &str = "activity-panel";

pub struct Dock {
    /// Activity is open, on every page.
    pub activity: bool,
    /// The last change was of what this page shows, so the dock moves to its
    /// new place. Selecting another server shows its page at once.
    pub moves: bool,
}

impl Default for Dock {
    fn default() -> Self {
        Self {
            activity: crate::dev::transfer_expanded()
                || crate::dev::edit_view().as_deref() == Some("popover"),
            moves: false,
        }
    }
}

impl Workspace {
    pub fn show_activity(&mut self, tx: &mut Tx) {
        self.dock.activity = true;
        self.move_dock(tx);
    }

    /// Takes the dock to its new place after a change of what it or the page
    /// shows. Everything that moves with its edge does so on one spring, and
    /// the terminal hears of its final size at once.
    pub fn move_dock(&mut self, tx: &mut Tx) {
        self.dock.moves = true;
        tx.motion(motion::spring());
        let environment = self.environment.get();
        let still = environment.reduced_motion;
        let sidebar = if self.sidebar_visible {
            crate::sidebar::WIDTH
        } else {
            0.
        };
        let under_files = self.dock_height();
        if !self.dock.activity
            && let Some(id) = &self.selected
            && let Some(Connection::Connected {
                view,
                terminals,
                files,
                ..
            }) = self.connections.get_mut(id)
            && view.shows_terminal()
            && let Some(pane) = terminals.active_mut()
        {
            let height = if view.shows_files() {
                under_files
            } else {
                environment.height
                    - crate::details::HEADER_HEIGHT
                    - files.transfers.banner_height()
                    - STRIP_HEIGHT
            };
            pane.move_to(environment.width - sidebar, height, still);
        }
    }

    /// Opens Activity, over the terminal if the dock shows one, or closes it.
    pub fn toggle_activity(&mut self, tx: &mut Tx) {
        let typing = self.focused_terminal_mut().is_some();
        self.dock.activity = !self.dock.activity;
        if typing {
            // The terminal goes, and the focus with it.
            tx.focus(TOGGLE, false);
        } else if !self.dock.activity {
            self.focus_terminal(tx);
        }
        self.move_dock(tx);
    }

    /// How high the open dock may get in this window.
    fn dock_room(&self) -> f32 {
        (self.environment.get().height - FILES_ROOM).max(FilesSettings::DOCK_MIN)
    }

    /// The open dock's height under the files.
    pub fn dock_height(&self) -> f32 {
        self.files_layout.settings.dock_height.min(self.dock_room())
    }
}

/// One thing in the middle of the strip: what it is about, what happens to it
/// and what can be done.
pub struct Note {
    glyph: IconName,
    color: Color,
    name: String,
    text: String,
    pub route: Option<String>,
    /// The text's colour, secondary by default.
    pub tone: Option<Color>,
    progress: Option<f32>,
    actions: Vec<El>,
}

impl Note {
    pub fn new(glyph: IconName, color: Color, name: String, text: String) -> Self {
        Self {
            glyph,
            color,
            name,
            text,
            route: None,
            tone: None,
            progress: None,
            actions: Vec::new(),
        }
    }

    pub fn action(mut self, action: El) -> Self {
        self.actions.push(action);
        self
    }

    /// `narrow` leaves the route to the tooltip.
    fn view(self, narrow: bool, t: &Theme) -> El {
        let whole = [
            &self.name,
            self.route.as_deref().unwrap_or_default(),
            &self.text,
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
        let glyph = sized(self.glyph, 14.).key("icon").color(self.color);
        let part = |key: &str, value: String, color: Color| {
            text(value)
                .key(key)
                .font(type_::META)
                .color(color)
                .shrink()
                .min_w(0.)
                .truncate()
        };
        let mut note = row()
            .key("dock-note")
            .child_exit(Transition::none())
            .role("status")
            .label(whole.clone())
            .grow(1.)
            .shrink()
            .min_w(0.)
            .h_full()
            .items_center()
            .justify_end()
            .gap(6.)
            .px(8.)
            .child(if self.glyph == IconName::Spinner {
                motion::spin(glyph)
            } else {
                glyph
            });
        let mut words = row()
            .key("words")
            .child_exit(Transition::none())
            .items_center()
            .gap(4.)
            .shrink()
            .min_w(0.)
            .help_when_truncated(whole);
        if !self.name.is_empty() {
            words = words.child(part("name", self.name, t.text).font(type_::META_MEDIUM));
        }
        if let Some(route) = self.route.filter(|_| !narrow) {
            words = words.child(part("route", route, t.secondary_text));
        }
        if !self.text.is_empty() {
            words = words.child(part(
                "text",
                self.text,
                self.tone.unwrap_or(t.secondary_text),
            ));
        }
        note = note.child(words);
        if let Some(progress) = self.progress {
            note = note
                .child(
                    el().key("track")
                        .w(72.)
                        .h(3.)
                        .radius(3.)
                        .fill(t.selection)
                        .child(
                            // The fill springs to each new value.
                            el().key("progress")
                                .h(3.)
                                .radius(3.)
                                .fill(t.accent)
                                .animated_width(72. * progress.clamp(0., 1.), motion::spring()),
                        ),
                )
                .child(
                    text(percent(progress))
                        .key("percent")
                        .font(type_::META)
                        .color(t.secondary_text),
                );
        }
        note.children(self.actions)
    }
}

pub fn percent(progress: f32) -> String {
    format!("{:.0} %", progress * 100.)
}

/// What the strip says, the most pressing first: a message about what was just
/// done here, a question, a failure, then what is running.
fn note(ws: &Workspace, t: &Theme) -> Option<Note> {
    if let Some((_, files)) = ws.page_files()
        && let Some(notice) = files.transfers.notice()
    {
        return Some(Note::new(
            IconName::Check,
            t.secondary_text,
            String::new(),
            notice.to_owned(),
        ));
    }
    let shown = ws.shown_question().map(|question| question.row);
    if let Some(row) = ws
        .queue
        .rows
        .iter()
        .find(|row| ws.queue.waiting(row.key) && shown != Some(row.key))
    {
        let mut note = Note::new(
            IconName::Warning,
            t.warning,
            row.name().to_owned(),
            "already exists".into(),
        );
        note.tone = Some(t.warning);
        note.route = Some(format!("→ {}", row.to.name()));
        return Some(note.action(answer_button("dock-answer", row.key, t)));
    }
    if let Some(row) = ws.queue.rows.iter().rev().find(|row| row.failed()) {
        let reason = row
            .reason()
            .map_or_else(|| "Error".to_owned(), |problem| problem.reason.clone());
        let mut note = Note::new(IconName::Error, t.danger, row.name().to_owned(), reason);
        note.route = Some(format!("→ {}", row.to.name()));
        note.tone = Some(t.danger);
        match ws.retry_state(row) {
            Retry::Ready => note = note.action(retry_button("dock-retry", row.key, t)),
            Retry::Blocked(why) => note.text = format!("{} · {why}", note.text),
            Retry::No => {}
        }
        let key = row.key;
        return Some(
            note.action(
                row_button("dock-dismiss", "Dismiss", IconName::Close, None, t)
                    .on_press(move |s: &mut App| s.ws.queue.dismiss(key)),
            ),
        );
    }
    if let Some(note) = edits::failure(ws, t) {
        return Some(note);
    }
    if let Some(row) = ws.queue.rows.iter().find(|row| row.active()) {
        let waiting = ws.queue.rows.iter().filter(|row| !row.finished()).count() - 1;
        let mut note = Note::new(
            direction_icon(row.direction),
            t.secondary_text,
            row.name().to_owned(),
            if waiting > 0 {
                format!("and {waiting} more")
            } else {
                String::new()
            },
        );
        note.route = Some(format!("→ {}", row.to.name()));
        note.progress = Some(row.progress());
        return Some(note);
    }
    edits::progress(ws, t).or_else(|| edits::unuploaded(ws, t))
}

pub fn direction_icon(direction: Direction) -> IconName {
    match direction {
        Direction::Upload => IconName::Upload,
        Direction::Download => IconName::Download,
        Direction::Relay => IconName::Copy,
    }
}

pub fn retry_button(key: impl Into<String>, row: u64, t: &Theme) -> El {
    small_icon_text_button(key, IconName::RotateCcw, "Retry", Variant::Secondary, t)
        .on_press(move |s: &mut App| s.ws.retry_transfer(row))
}

pub fn answer_button(key: impl Into<String>, row: u64, t: &Theme) -> El {
    small_button(key, "Answer…", Variant::Secondary, t)
        .on_press(move |s: &mut App| s.ws.ask_here(row))
}

/// The dock under the selected server's page. `None` while there is neither a
/// server nor anything to show.
pub fn view(ws: &Workspace, t: &Theme) -> Option<El> {
    if ws.selected_server().is_none() && !crate::activity::any(ws) {
        return None;
    }
    let session = ws
        .selected
        .as_ref()
        .and_then(|id| match ws.connections.get(id) {
            Some(Connection::Connected {
                view, terminals, ..
            }) => Some((id.as_str(), *view, terminals)),
            _ => None,
        });
    let view = session.map_or(SessionView::Files, |(_, view, _)| view);
    let body = if ws.dock.activity {
        let panel = el()
            .w_full()
            .h_full()
            .fill(t.content(t.panel))
            .child(crate::activity::panel(ws, t));
        Some(("dock-activity".to_owned(), panel))
    } else if let Some((id, _, terminals)) = session.filter(|_| view.shows_terminal()) {
        // Another server's terminal replaces this one at once.
        Some((
            format!("dock-terminal/{id}"),
            terminal(ws, id, terminals, t),
        ))
    } else {
        None
    };
    // What a closing dock showed goes down with it. Otherwise one body takes
    // the place of another at once.
    let still = ws.environment.get().reduced_motion || body.is_some() || !ws.dock.moves;
    let mut dock = col()
        .key("dock")
        .child_exit(motion::covered(still))
        .w_full()
        .child(strip(ws, session, body.is_some(), t));
    let whole = !view.shows_files();
    if whole {
        // The header above has an edge of its own.
        dock = dock.grow(1.).shrink().min_h(0.);
    } else {
        dock = dock.border_sides([1., 0., 0., 0.], t.border);
    }
    if let Some((key, body)) = body {
        let place = el()
            .key(key)
            .child_exit(Transition::none())
            .transition(Transition::none())
            .w_full()
            .child(body);
        dock = if whole {
            dock.child(place.grow(1.).shrink().min_h(0.))
        } else {
            dock.child(place.h(ws.dock_height())).child(divider(ws, t))
        };
    }
    Some(dock)
}

/// The active terminal. It fades in as it arrives; one tab replaces another at
/// once.
fn terminal(ws: &Workspace, id: &str, terminals: &Terminals, t: &Theme) -> El {
    let mut view = row()
        .key("session-terminal")
        .child_exit(Transition::none())
        .w_full()
        .h_full()
        .children(
            terminals
                .active()
                .map(|pane| motion::fade_in(pane.view(id, t), motion::FAST, true)),
        );
    if !t.glassy {
        view = view.fill(t.panel);
    }
    let still = ws.environment.get().reduced_motion || t.glassy || !ws.dock.moves;
    motion::replace("terminal-view", view, still)
}

/// The dock's top edge, which resizes it.
fn divider(ws: &Workspace, t: &Theme) -> El {
    const TARGET: layout::Target = layout::Target::Dock;
    let active = ws
        .files_layout
        .drag
        .as_ref()
        .is_some_and(|drag| drag.target == TARGET);
    let mut handle = el()
        .key("dock-divider")
        .role("separator")
        .label("Resize")
        .absolute(0., -4.)
        .w_full()
        .h(8.)
        .cursor(Cursor::ResizeRow)
        // The shell keeps the keys while its height changes.
        .preserve_focus_on_press(true)
        .on_double_press(|s: &mut App, tx: &mut Tx| {
            s.ws.files_layout.reset(TARGET);
            s.ws.save_files_layout(tx);
        })
        .on_drag(|s: &mut App, drag: &mut rune::Drag, tx: &mut Tx| {
            if drag.clicks > 1 {
                return;
            }
            match drag.phase {
                Phase::Down => {
                    let room = s.ws.dock_room();
                    s.ws.files_layout.begin(TARGET, room);
                }
                Phase::Move => {
                    // The edge stays under the pointer.
                    tx.instant();
                    s.ws.files_layout.move_by(drag.dy);
                }
                Phase::Up => {
                    s.ws.files_layout.end(drag.dy);
                    s.ws.save_files_layout(tx);
                }
            }
        });
    if active {
        handle = handle.child(el().absolute(0., 3.).w_full().h(1.).fill(t.secondary_text));
    }
    handle
}

/// `open` is whether there is a panel under the strip.
fn strip(
    ws: &Workspace,
    session: Option<(&str, SessionView, &Terminals)>,
    open: bool,
    t: &Theme,
) -> El {
    let activity = ws.dock.activity;
    let mut strip = row()
        .key("dock-strip")
        .child_exit(Transition::none())
        .w_full()
        .h(STRIP_HEIGHT)
        .items_center()
        .fill(t.chrome(t.sidebar));
    if let Some((id, view, terminals)) = session {
        let shown = view.shows_terminal() && !activity;
        if !terminals.tabs.is_empty() {
            strip = strip.child(tabs::tabs(id, terminals, shown, open, t));
        }
        strip = strip.child(tabs::add_button(open, t));
    }
    // Activity says it all while it is open.
    let note = note(ws, t).filter(|_| !activity);
    let narrow = ws.environment.get().width <= NARROW;
    let middle = row()
        .key("dock-middle")
        .child_exit(Transition::none())
        .grow(1.)
        .shrink()
        // Its words are cut first; then the tabs scroll.
        .min_w(if note.is_some() { NOTE_MIN } else { 0. })
        .h_full()
        .clip_rounded(0.)
        .children(note.map(|note| note.view(narrow, t)));
    strip
        .child(tabs::edge(middle, open, t))
        .child(tabs::edge(toggle(ws, t), open && !activity, t))
}

fn toggle(ws: &Workspace, t: &Theme) -> El {
    let open = ws.dock.activity;
    let (count, failed) = crate::activity::attention(ws);
    let label = match count {
        0 => "Activity".to_owned(),
        1 => "Activity, 1 needs attention".to_owned(),
        _ => format!("Activity, {count} need attention"),
    };
    let ink = if open { t.text } else { t.secondary_text };
    let toggle = row()
        .key(TOGGLE)
        .role("button")
        .label(label)
        .expanded(open)
        .focusable(true)
        .child_exit(Transition::none())
        .h_full()
        .px(10.)
        .gap(6.)
        .items_center()
        .help(if open {
            "Hide Activity"
        } else {
            "Show Activity"
        })
        .child(
            text("Activity")
                .key("label")
                .font(type_::META)
                .color(ink)
                .a11y_hidden(),
        )
        .children((count > 0).then(|| {
            let (color, fill) = if failed {
                (t.danger, t.danger_bg)
            } else {
                (t.warning, t.warning_bg)
            };
            text(count.to_string())
                .key("count")
                .font(type_::META_MEDIUM)
                .color(color)
                .px(6.)
                .radius(999.)
                .fill(fill)
                .a11y_hidden()
        }))
        .on_press(|s: &mut App, tx: &mut Tx| s.ws.toggle_activity(tx));
    let toggle = button::focus(toggle, t);
    if open {
        toggle.fill(t.content(t.panel))
    } else {
        toggle.hover_fill(t.chrome(t.hover))
    }
}

// ----- What the rows of Activity are made of -----

/// The buttons at the end of a row.
pub fn row_actions() -> El {
    row()
        .key("actions")
        .child_exit(Transition::none())
        .items_center()
        .gap(4.)
}

/// A 24 px icon button of a row or the strip, named by its tooltip.
pub fn row_button(
    key: impl Into<String>,
    label: &str,
    name: IconName,
    tone: Option<Color>,
    t: &Theme,
) -> El {
    let button = button::ghost(
        row()
            .key(key.into())
            .role("button")
            .label(label)
            .help(label)
            .focusable(true)
            .size(24., 24.)
            .center()
            .radius(6.)
            .hover_group(),
        t,
    );
    let glyph = sized(name, 14.);
    button.child(match tone {
        Some(tone) => glyph.color(tone),
        None => glyph.color(t.secondary_text).group_color(t.text),
    })
}

/// A row of Activity: an icon, what it is and where, and its actions. More
/// lines go under it with [`activity_line`].
pub fn activity_row_with(
    key: impl Into<String>,
    glyph: El,
    name: &str,
    place: &str,
    actions: El,
    t: &Theme,
) -> El {
    col()
        .key(key.into())
        .child_exit(Transition::none())
        .w_full()
        .px(12.)
        .py(4.)
        .border_sides([0., 0., 1., 0.], t.border)
        .child(
            row()
                .key("heading")
                .w_full()
                .min_h(28.)
                .items_center()
                .gap(8.)
                .child(glyph)
                .child(
                    text(name)
                        .key("name")
                        .font(type_::BODY_MEDIUM)
                        .color(t.text)
                        .shrink()
                        .min_w(0.)
                        .truncate()
                        .help_when_truncated(name),
                )
                .child(
                    text(place)
                        .key("place")
                        .font(type_::META)
                        .color(t.secondary_text)
                        .grow(1.)
                        .shrink()
                        .min_w(0.)
                        .truncate()
                        .help_when_truncated(place),
                )
                .child(actions),
        )
}

/// A row without actions.
pub fn activity_row(key: impl Into<String>, glyph: El, name: &str, place: &str, t: &Theme) -> El {
    activity_row_with(key, glyph, name, place, row_actions(), t)
}

/// A line under a row's heading, aligned with its name.
pub fn activity_line(key: &str, value: &str, color: Color) -> El {
    text(value)
        .key(key)
        .font(type_::META)
        .color(color)
        .pl(LINE_INDENT)
        .pb(4.)
        .wrap()
}

/// Icon and gap.
pub const LINE_INDENT: f32 = 16. + 8.;

/// How a transfer's row is doing, at its end.
pub fn row_state(row: &Row) -> String {
    use vela_core::transfer::Status;
    match row.status {
        Status::Queued => "Queued".into(),
        Status::Preparing => "Preparing…".into(),
        Status::Running if row.speed > 0. => {
            format!("{:.1} MB/s · {}", row.speed, percent(row.progress()))
        }
        Status::Running => percent(row.progress()),
        Status::Cancelled => "Canceled".into(),
        Status::Completed | Status::CompletedWithErrors | Status::Error => row
            .finished
            .map(crate::files::metadata::clock)
            .unwrap_or_default(),
    }
}
