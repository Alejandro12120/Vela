//! The dock at the bottom of a page: a strip that always shows, with what is
//! running or needs attention on any server and the way into Activity, and the
//! Activity panel under it while it is open.

use rune::{Color, El, Transition, Tx, col, el, row, text};
use vela_core::transfer::Direction;

use crate::{
    App,
    components::{
        button::{self, Variant, small_button, small_icon_text_button},
        motion,
    },
    files::{
        edits,
        queue::{Retry, Row},
    },
    icons::{IconName, sized},
    theme::{Theme, type_},
    workspace::{Connection, Workspace},
};

pub const STRIP_HEIGHT: f32 = 30.;
/// The open panel's height, and how much of the window it may take.
const HEIGHT: f32 = 236.;
const MAX_HEIGHT: f32 = 0.46;
pub const TOGGLE: &str = "toggle-activity";
pub const PANEL: &str = "activity-panel";

pub struct Dock {
    /// Activity is open, on every page.
    pub activity: bool,
}

impl Default for Dock {
    fn default() -> Self {
        Self {
            activity: crate::dev::transfer_expanded()
                || crate::dev::edit_view().as_deref() == Some("popover"),
        }
    }
}

impl Workspace {
    pub fn show_activity(&mut self, _: &mut Tx) {
        self.dock.activity = true;
    }

    pub fn toggle_activity(&mut self, _: &mut Tx) {
        self.dock.activity = !self.dock.activity;
    }

    /// The open panel's height in this window.
    pub fn dock_height(&self) -> f32 {
        HEIGHT.min(self.environment.get().height * MAX_HEIGHT)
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

    fn view(self, t: &Theme) -> El {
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
        if let Some(route) = self.route {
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
    let page = ws.selected.as_ref().and_then(|id| ws.connections.get(id));
    if let Some(Connection::Connected { files, .. }) = page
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
    let open = ws.dock.activity;
    let dock = col()
        .key("dock")
        .child_exit(Transition::none())
        .w_full()
        .fill(t.content(t.panel))
        .border_sides([1., 0., 0., 0.], t.border)
        .child(strip(ws, t));
    Some(if open {
        dock.child(
            el().key("dock-body")
                .w_full()
                .h(ws.dock_height())
                .border_sides([1., 0., 0., 0.], t.border)
                .child(crate::activity::panel(ws, t)),
        )
    } else {
        dock
    })
}

fn strip(ws: &Workspace, t: &Theme) -> El {
    let open = ws.dock.activity;
    row()
        .key("dock-strip")
        .child_exit(Transition::none())
        .w_full()
        .h(STRIP_HEIGHT)
        .items_center()
        .fill(t.chrome(t.sidebar))
        // Activity says it all while it is open.
        .children(note(ws, t).filter(|_| !open).map(|note| note.view(t)))
        .children(open.then(|| el().key("dock-space").grow(1.)))
        .child(toggle(ws, t))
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
