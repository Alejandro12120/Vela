//! Activity: the transfers, remote edits and agents of every server in one
//! list, in the dock. Each row names its route or server.

use rune::{El, ScrollSpec, Transition, Tx, col, el, row, text};
use vela_core::transfer::Status;

use crate::{
    App,
    components::{
        button::{Variant, small_button},
        motion,
    },
    dock::{self, activity_line, activity_row_with, row_actions, row_button},
    files::{
        edits, metadata,
        queue::{Retry, Row},
    },
    icons::{IconName, icon, sized},
    theme::{Theme, type_},
    workspace::Workspace,
};

/// What one server is doing and what of it needs attention, for its row in the
/// server list.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ServerActivity {
    /// How far its running transfer is, from 0 to 1.
    pub running: Option<f32>,
    /// Transfers that failed and are neither retried nor dismissed.
    pub failed: usize,
    /// Edited files whose changes are not on the server yet.
    pub unuploaded: usize,
}

/// The activity of server `id`, connected or not. Cheap enough for each frame.
pub fn server_activity(ws: &Workspace, id: &str) -> ServerActivity {
    let rows = || ws.queue.rows.iter().filter(|row| row.involves(id));
    ServerActivity {
        running: rows().find(|row| row.active()).map(Row::progress),
        failed: rows().filter(|row| row.failed()).count(),
        unuploaded: ws.edits.unuploaded(id),
    }
}

/// How many things wait for the user, and whether any of them failed.
/// Approvals are not counted: they show themselves.
pub fn attention(ws: &Workspace) -> (usize, bool) {
    let failed = ws.queue.rows.iter().filter(|row| row.failed()).count();
    let shown = ws.shown_question().map(|question| question.row);
    let waiting = ws
        .queue
        .rows
        .iter()
        .filter(|row| ws.queue.waiting(row.key) && shown != Some(row.key))
        .count();
    (failed + waiting + ws.edits.attention(), failed > 0)
}

pub fn any(ws: &Workspace) -> bool {
    !ws.queue.rows.is_empty() || !ws.edits.rows.is_empty() || attention(ws).0 > 0
}

/// The list, newest transfers first, then the edits and the agents.
pub fn panel(ws: &Workspace, t: &Theme) -> El {
    let mut list = col()
        .key(dock::PANEL)
        .role("region")
        .label("Activity")
        .child_exit(Transition::none())
        .w_full()
        .h_full()
        .scroll(ScrollSpec::default())
        .on_escape(|s: &mut App, tx: &mut Tx| {
            s.ws.dock.activity = false;
            s.ws.move_dock(tx);
            tx.focus(dock::TOGGLE, false);
        });
    let edits = edits::rows(ws, t);
    let agents = crate::mcp::live::agents_section(ws, t);
    if ws.queue.rows.is_empty() && edits.is_empty() && agents.is_none() {
        return list.child(
            text("Nothing is running")
                .key("activity-none")
                .font(type_::BODY)
                .color(t.secondary_text)
                .padding(12.),
        );
    }
    if ws.queue.rows.iter().any(Row::finished) {
        list = list.child(
            heading("Transfers", t).child(
                small_button("clear-jobs", "Clear", Variant::Secondary, t)
                    .help("Clear Finished Transfers")
                    .on_press(|s: &mut App| s.ws.queue.clear()),
            ),
        );
    }
    list.children(ws.queue.rows.iter().rev().map(|row| transfer(ws, row, t)))
        .children((!edits.is_empty() && !ws.queue.rows.is_empty()).then(|| heading("Edits", t)))
        .children(edits)
        .children(agents.into_iter().flatten())
}

/// The name of a group of rows. Its action goes at the end.
pub fn heading(name: &str, t: &Theme) -> El {
    row()
        .key(format!("activity-heading/{name}"))
        .w_full()
        .min_h(32.)
        .px(12.)
        .gap(8.)
        .items_center()
        .border_sides([0., 0., 1., 0.], t.border)
        .child(
            text(name)
                .font(type_::META_MEDIUM)
                .color(t.secondary_text)
                .grow(1.)
                .shrink()
                .min_w(0.)
                .truncate(),
        )
}

fn transfer(ws: &Workspace, item: &Row, t: &Theme) -> El {
    let key = item.key;
    let waiting = ws.queue.waiting(key);
    let state = |label: String, color| text(label).key("state").font(type_::META).color(color);
    let mut actions = row_actions();
    if waiting {
        actions = actions
            .child(state("Already exists".into(), t.warning))
            .child(dock::answer_button(
                format!("transfer-answer/{key}"),
                key,
                t,
            ));
    } else if item.failed() || item.status == Status::Cancelled {
        if item.status == Status::Cancelled {
            actions = actions.child(state(dock::row_state(item), t.secondary_text));
        }
        match ws.retry_state(item) {
            Retry::Ready => {
                actions =
                    actions.child(dock::retry_button(format!("transfer-retry/{key}"), key, t));
            }
            Retry::Blocked(why) => actions = actions.child(state(why, t.secondary_text)),
            Retry::No => {}
        }
    } else {
        actions = actions.child(state(dock::row_state(item), t.secondary_text));
    }
    if item.status == Status::Completed {
        actions = actions.child(sized(IconName::Check, 14.).key("done").color(t.success));
    }
    actions = actions.child(if item.finished() {
        row_button(
            format!("transfer-dismiss/{key}"),
            "Dismiss",
            IconName::Close,
            None,
            t,
        )
        .on_press(move |s: &mut App| s.ws.queue.dismiss(key))
    } else {
        row_button(
            format!("transfer-cancel/{key}"),
            "Cancel",
            IconName::Close,
            None,
            t,
        )
        .on_press(move |s: &mut App| s.ws.queue.cancel(key))
    });
    let mut view = activity_row_with(
        format!("transfer/{key}"),
        icon(dock::direction_icon(item.direction))
            .key("icon")
            .color(t.secondary_text),
        item.name(),
        &format!("{} → {}", item.from.name(), item.to.name()),
        actions,
        t,
    );
    if item.active() {
        if let Some((index, path)) = item.file.as_ref().filter(|_| item.totals.files > 1) {
            let name = path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy();
            let line = format!(
                "{index} of {} · {}",
                item.totals.files,
                vela_core::text::visible(&name)
            );
            view = view.child(activity_line("line", &line, t.secondary_text).truncate());
        }
        view = view.child(
            el().key("track")
                .w_full()
                .h(3.)
                .mb(4.)
                .radius(3.)
                .fill(t.selection)
                .child(
                    el().key("progress")
                        .h(3.)
                        .radius(3.)
                        .fill(t.accent)
                        .w_frac(item.progress().clamp(0., 1.)),
                ),
        );
    } else if item.status == Status::Completed && item.problems.is_empty() {
        let files = if item.totals.files == 1 {
            "1 file".to_owned()
        } else {
            format!("{} files", item.totals.files)
        };
        let line = format!("{files} · {}", metadata::format_size(item.totals.bytes));
        view = view.child(activity_line("line", &line, t.secondary_text));
    }
    problems(view, item, t)
}

/// Why the row failed or left something out: the main reason, and the others
/// on request.
fn problems(mut view: El, item: &Row, t: &Theme) -> El {
    let Some(first) = item.reason() else {
        return view;
    };
    let line = |problem: &crate::files::queue::Problem| {
        let line = if problem.path.is_empty() {
            problem.reason.clone()
        } else {
            format!("{} · {}", problem.reason, problem.path)
        };
        let color = if problem.failed {
            t.danger
        } else {
            t.secondary_text
        };
        (line, color)
    };
    let (reason, color) = line(first);
    view = view.child(activity_line("reason", &reason, color));
    let others = item.problems.len() - 1 + item.more_problems;
    if others == 0 {
        return view;
    }
    let key = item.key;
    let label = if item.expanded {
        "Hide".to_owned()
    } else {
        format!("Show {others} more")
    };
    if item.expanded {
        for (index, problem) in item
            .problems
            .iter()
            .filter(|problem| !std::ptr::eq(*problem, first))
            .enumerate()
        {
            let (text, color) = line(problem);
            view = view.child(activity_line(&format!("problem/{index}"), &text, color));
        }
        if item.more_problems > 0 {
            view = view.child(activity_line(
                "problems-left",
                &format!("and {} more", item.more_problems),
                t.secondary_text,
            ));
        }
    }
    view.child(motion::plain(
        small_button(
            format!("transfer-details/{key}"),
            &label,
            Variant::Secondary,
            t,
        )
        .expanded(item.expanded)
        .self_start()
        .ml(dock::LINE_INDENT)
        .mb(4.)
        .on_press(move |s: &mut App| {
            if let Some(row) = s.ws.queue.row_mut(key) {
                row.expanded = !row.expanded;
            }
        }),
        t.still,
    ))
}
