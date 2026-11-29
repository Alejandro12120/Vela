use std::{
    borrow::Cow,
    collections::BTreeSet,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant, SystemTime},
};

use gpui::{
    AnimationExt, Context, Entity, FocusHandle, FontWeight, Render, Role, SpringAnimation,
    WeakEntity, Window, div, prelude::*, px,
};
use vela_core::{
    Session,
    transfer::{
        self, Answer, Choice, Conflict, Direction, Event, ItemResult, JobId, Status, Totals,
    },
};

use crate::{
    components::{
        button::{Variant, button, icon_button, icon_text_button},
        modal,
        motion::{self, SPRING},
    },
    dev, file_metadata,
    icons::{IconName, icon},
    move_paths,
    pane::{Pane, Source, finder::Purpose},
    theme::Theme,
};

/// Tall enough for the history list and its button.
const HISTORY_HEIGHT: f32 = 240.;

struct Row {
    id: JobId,
    direction: Direction,
    relay: Option<String>,
    staging: Option<Purpose>,
    status: Status,
    totals: Totals,
    file: Option<(usize, PathBuf)>,
    bytes: u64,
    started: Option<Instant>,
    speed: f64,
    errors: usize,
    details: Vec<String>,
    cancel: transfer::Cancel,
}

impl Row {
    fn update(&mut self, event: Event) {
        match event {
            Event::Status(status) => {
                self.status = status;
                if status == Status::Running {
                    self.started = Some(Instant::now());
                }
            }
            Event::Planned(totals) => self.totals = totals,
            Event::File { index, path } => self.file = Some((index, path)),
            Event::Progress { bytes } => {
                self.bytes = bytes;
                if let Some(started) = self.started {
                    self.speed = bytes as f64 / started.elapsed().as_secs_f64().max(0.001) / 1e6;
                }
            }
            Event::Item {
                source,
                result:
                    ItemResult::Failed(reason)
                    | ItemResult::Incomplete(reason)
                    | ItemResult::Skipped(reason),
                ..
            } => {
                self.details
                    .push(format!("{} · {reason}", source.display()));
            }
            Event::Finished(summary) => {
                self.status = summary.status;
                self.errors = summary.errors;
            }
            _ => {}
        }
    }

    fn progress(&self) -> f32 {
        ratio(
            self.bytes,
            self.totals,
            self.file
                .as_ref()
                .map_or(0, |(index, _)| index.saturating_sub(1)),
        )
    }

    fn active(&self) -> bool {
        matches!(self.status, Status::Preparing | Status::Running)
    }
}

fn ratio(bytes: u64, totals: Totals, files: usize) -> f32 {
    if totals.bytes > 0 {
        (bytes as f32 / totals.bytes as f32).clamp(0., 1.)
    } else if totals.files > 0 {
        (files as f32 / totals.files as f32).clamp(0., 1.)
    } else {
        0.
    }
}

fn status_label(status: Status, errors: usize) -> String {
    match status {
        Status::Queued => "Queued".into(),
        Status::Preparing => "Preparing…".into(),
        Status::Running => "In Progress".into(),
        Status::Completed => "Completed".into(),
        Status::CompletedWithErrors => format!("Completed with errors ({errors})"),
        Status::Cancelled => "Canceled".into(),
        Status::Error => "Error".into(),
    }
}

struct Deletion {
    source: Source,
    server: Option<String>,
    paths: Vec<PathBuf>,
    pane: WeakEntity<Pane>,
}

struct PendingConflict {
    job: Option<JobId>,
    conflict: Conflict,
    allow_overwrite: bool,
}

pub(crate) enum TransferOrigin {
    Pane,
    Session(Session),
    StagedUpload(Session, Rc<crate::staging::Directory>),
    Relay {
        source: Session,
        destination: Session,
        label: String,
    },
}

pub struct Transfers {
    session: Session,
    rows: Vec<Row>,
    expanded: bool,
    conflicts: Vec<PendingConflict>,
    deletion: Option<Deletion>,
    apply_all: bool,
    focus: FocusHandle,
    last: FocusHandle,
    previous: Option<FocusHandle>,
    error: Option<String>,
    finder_notice: Option<(Instant, &'static str)>,
}

impl Transfers {
    pub fn new(session: Session, cx: &mut Context<Self>) -> Self {
        Self {
            session,
            rows: Vec::new(),
            expanded: dev::transfer_expanded(),
            conflicts: Vec::new(),
            deletion: None,
            apply_all: false,
            focus: cx.focus_handle(),
            last: cx.focus_handle().tab_stop(true),
            previous: None,
            error: None,
            finder_notice: None,
        }
    }

    pub fn enqueue(
        &mut self,
        spec: transfer::Spec,
        target: WeakEntity<Pane>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.enqueue_using(TransferOrigin::Pane, spec, target, window, cx);
    }

    pub fn enqueue_using(
        &mut self,
        origin: TransferOrigin,
        spec: transfer::Spec,
        target: WeakEntity<Pane>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let default_session = self.session.clone();
        cx.spawn_in(window, async move |this, cx| {
            let direction = spec.direction;
            let mut changed = BTreeSet::from([spec.destination.clone()]);
            let mut staging = None;
            let (job, relay) = match origin {
                TransferOrigin::Pane => (default_session.enqueue_transfer(spec).await, None),
                TransferOrigin::Session(session) => (session.enqueue_transfer(spec).await, None),
                TransferOrigin::StagedUpload(session, directory) => {
                    staging = Some(directory);
                    (session.enqueue_transfer(spec).await, None)
                }
                TransferOrigin::Relay {
                    source,
                    destination,
                    label,
                } => (
                    destination
                        .enqueue_relay(source, spec.sources, spec.destination)
                        .await,
                    Some(label),
                ),
            };
            // The queued upload owns the staged paths until it stops using them.
            let _staging = staging;
            let job = match job {
                Ok(job) => job,
                Err(error) => {
                    let _ = this.update_in(cx, |this, _, cx| {
                        this.error = Some(error.to_string());
                        cx.notify();
                    });
                    return;
                }
            };
            let id = job.id;
            if this
                .update_in(cx, |this, _, cx| {
                    this.rows.push(Row {
                        id,
                        direction,
                        relay,
                        staging: None,
                        status: Status::Queued,
                        totals: Totals::default(),
                        file: None,
                        bytes: 0,
                        started: None,
                        speed: 0.,
                        errors: 0,
                        details: Vec::new(),
                        cancel: job.cancel.clone(),
                    });
                    cx.notify();
                })
                .is_err()
            {
                job.cancel.cancel();
                return;
            }

            while let Ok(event) = job.events.recv().await {
                if dev::logging() {
                    dev::log(format_args!("job {id}: {event:?}"));
                }
                if let Event::Item {
                    destination: Some(path),
                    ..
                } = &event
                    && let Some(parent) = path.parent()
                {
                    changed.insert(parent.to_owned());
                }
                let finished = matches!(event, Event::Finished(_));
                if this
                    .update_in(cx, |this, window, cx| {
                        if let Event::Conflict(conflict) = event {
                            this.conflicts.push(PendingConflict {
                                job: Some(id),
                                conflict,
                                allow_overwrite: true,
                            });
                        } else if let Some(row) = this.rows.iter_mut().find(|row| row.id == id) {
                            row.update(event);
                        }
                        if finished {
                            this.conflicts.retain(|pending| pending.job != Some(id));
                            this.restore_focus(window, cx);
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    job.cancel.cancel();
                    return;
                }
                if finished {
                    break;
                }
            }
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(row) = this.rows.iter_mut().find(|row| row.id == id)
                    && matches!(
                        row.status,
                        Status::Queued | Status::Preparing | Status::Running
                    )
                {
                    row.status = Status::Error;
                    row.details
                        .push("The session ended during the transfer.".into());
                    this.conflicts.retain(|pending| pending.job != Some(id));
                    this.restore_focus(window, cx);
                    cx.notify();
                }
                let _ = target.update(cx, |pane, cx| {
                    pane.refresh_changed(changed, None, window, cx)
                });
            });
        })
        .detach();
    }

    pub fn track_stage(&mut self, job: &transfer::Job, purpose: Purpose, cx: &mut Context<Self>) {
        self.error = None;
        self.finder_notice = None;
        self.rows.push(Row {
            id: job.id,
            direction: Direction::Download,
            relay: None,
            staging: Some(purpose),
            status: Status::Queued,
            totals: Totals::default(),
            file: None,
            bytes: 0,
            started: None,
            speed: 0.,
            errors: 0,
            details: Vec::new(),
            cancel: job.cancel.clone(),
        });
        cx.notify();
    }

    pub fn stage_event(&mut self, id: JobId, event: Event, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.iter_mut().find(|row| row.id == id) {
            row.update(event);
            cx.notify();
        }
    }

    pub fn finder_error(&mut self, error: String, cx: &mut Context<Self>) {
        self.finder_notice = None;
        self.error = Some(error);
        cx.notify();
    }

    pub fn finder_notice(&mut self, notice: &'static str, window: &Window, cx: &mut Context<Self>) {
        let shown = Instant::now();
        self.finder_notice = Some((shown, notice));
        cx.notify();
        let timer = cx.background_executor().timer(Duration::from_secs(5));
        cx.spawn_in(window, async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |this, cx| {
                if this
                    .finder_notice
                    .is_some_and(|(timestamp, _)| timestamp == shown)
                {
                    this.finder_notice = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn confirm_delete(
        &mut self,
        source: Source,
        server: Option<String>,
        paths: Vec<PathBuf>,
        pane: WeakEntity<Pane>,
        cx: &mut Context<Self>,
    ) {
        if !paths.is_empty() && self.deletion.is_none() {
            self.deletion = Some(Deletion {
                source,
                server,
                paths,
                pane,
            });
            cx.notify();
        }
    }

    fn restore_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.deletion.is_none() && self.conflicts.is_empty() {
            let previous = self.previous.take();
            if self.focus.contains_focused(window, cx)
                && let Some(previous) = previous
            {
                previous.focus(window, cx);
            }
        }
    }

    fn answer(&mut self, choice: Choice, window: &mut Window, cx: &mut Context<Self>) {
        if !self.conflicts.is_empty() {
            if choice == Choice::Overwrite && !self.conflicts[0].allow_overwrite {
                return;
            }
            self.conflicts.remove(0).conflict.answer(Answer {
                choice,
                apply_to_all: std::mem::take(&mut self.apply_all),
            });
        }
        self.restore_focus(window, cx);
        cx.notify();
    }

    pub fn move_paths(
        &mut self,
        source: Source,
        sources: Vec<PathBuf>,
        folder: PathBuf,
        pane: WeakEntity<Pane>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let outcome = move_paths::run(
                source,
                sources,
                folder,
                &executor,
                |conflict, allow_overwrite| {
                    this.update(cx, |this, cx| {
                        this.conflicts.push(PendingConflict {
                            job: None,
                            conflict,
                            allow_overwrite,
                        });
                        cx.notify();
                    })
                    .is_ok()
                },
            )
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.error = (!outcome.errors.is_empty()).then(|| outcome.errors.join("\n"));
                let _ = pane.update(cx, |pane, cx| {
                    pane.refresh_after_move(outcome.parents, outcome.moved, window, cx);
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut deletion) = self.deletion.take() else {
            return;
        };
        self.restore_focus(window, cx);
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let mut errors = Vec::new();
            let mut parents = BTreeSet::new();
            deletion.paths.sort();
            let mut removed: Vec<PathBuf> = Vec::new();
            for path in deletion.paths {
                if let Some(parent) = path.parent() {
                    parents.insert(parent.to_owned());
                }
                if removed.iter().any(|parent| path.starts_with(parent)) {
                    continue;
                }
                match deletion.source.delete(path.clone(), &executor).await {
                    Ok(()) => removed.push(path),
                    Err(error) => errors.push(format!("{} · {error}", path.display())),
                }
            }
            let _ = this.update_in(cx, |this, window, cx| {
                this.error = (!errors.is_empty()).then(|| errors.join("\n"));
                let _ = deletion.pane.update(cx, |pane, cx| {
                    pane.refresh_changed(parents, None, window, cx)
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.conflicts.is_empty() {
            self.answer(Choice::Cancel, window, cx);
        } else {
            self.deletion = None;
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    fn dialog_button(
        id: &'static str,
        label: &'static str,
        theme: Theme,
        cx: &Context<Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + Clone + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        let click = action.clone();
        button(
            id,
            label,
            Variant::Secondary,
            theme,
            cx.listener(move |this, _, window, cx| click(this, window, cx)),
        )
        .on_action(cx.listener(move |this, _: &modal::Confirm, window, cx| {
            cx.stop_propagation();
            action(this, window, cx);
        }))
    }

    fn toggle_policy(&mut self, cx: &mut Context<Self>) {
        self.apply_all = !self.apply_all;
        cx.notify();
    }

    fn dialog(&self, theme: Theme, cx: &Context<Self>) -> Option<gpui::Div> {
        let (title, lead, body, footer) = if let Some(pending) = self.conflicts.first() {
            let conflict = &pending.conflict;
            let now = SystemTime::now().into();
            let metadata = |label, entry: &vela_core::Entry| {
                div()
                    .flex()
                    .justify_between()
                    .gap_2()
                    .child(div().font_weight(FontWeight::MEDIUM).child(label))
                    .child(
                        div()
                            .min_w_0()
                            .text_color(theme.secondary_text)
                            .child(format!(
                                "{} · {}",
                                file_metadata::size(entry),
                                file_metadata::modified(entry.mtime, now),
                            )),
                    )
            };
            let body = div()
                .flex()
                .flex_col()
                .gap_2()
                .child(metadata("Source", &conflict.source))
                .child(metadata("Destination", &conflict.existing))
                .child(
                    div()
                        .id("apply-all")
                        .role(Role::CheckBox)
                        .aria_toggled(if self.apply_all {
                            gpui::Toggled::True
                        } else {
                            gpui::Toggled::False
                        })
                        .tab_index(0)
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap_2()
                        .hover(move |s| s.bg(theme.hover))
                        .focus(move |s| s.bg(theme.selection))
                        .child(
                            div()
                                .w(px(16.))
                                .h(px(16.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(4.))
                                .border_1()
                                .border_color(theme.control_border)
                                .when(self.apply_all, |box_| {
                                    box_.child(
                                        icon(IconName::Check).size(px(12.)).text_color(theme.text),
                                    )
                                }),
                        )
                        .child("Apply to all conflicts in this job")
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_policy(cx)))
                        .on_action(cx.listener(|this, _: &modal::Confirm, _, cx| {
                            cx.stop_propagation();
                            this.toggle_policy(cx);
                        })),
                );
            let footer = div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div().flex().flex_wrap().justify_end().gap_2().children(
                        [
                            ("Overwrite", Choice::Overwrite),
                            ("Skip", Choice::Skip),
                            ("Rename", Choice::Rename),
                        ]
                        .into_iter()
                        .filter(|(_, choice)| {
                            *choice != Choice::Overwrite || pending.allow_overwrite
                        })
                        .map(|(label, choice)| {
                            Self::dialog_button(label, label, theme, cx, move |this, window, cx| {
                                this.answer(choice, window, cx)
                            })
                        }),
                    ),
                )
                .child(
                    div().flex().justify_end().child(
                        Self::dialog_button(
                            "cancel-transfer",
                            "Cancel Job",
                            theme,
                            cx,
                            |this, window, cx| this.answer(Choice::Cancel, window, cx),
                        )
                        .track_focus(&self.last),
                    ),
                );
            (
                format!(
                    "“{}” already exists at the destination",
                    conflict.existing.name.to_string_lossy()
                ),
                Some((IconName::Warning, theme.warning)),
                body,
                footer,
            )
        } else if let Some(deletion) = &self.deletion {
            let count = deletion.paths.len();
            let items = if count == 1 {
                "1 item".into()
            } else {
                format!("{count} items")
            };
            let remote = matches!(deletion.source, Source::Remote(_));
            let title = if remote {
                format!(
                    "Delete {items} from {}?",
                    deletion.server.as_deref().unwrap_or("the server")
                )
            } else {
                format!("Move {items} to the Trash?")
            };
            let body = div().when(remote, |body| {
                body.text_color(theme.danger)
                    .child("This action can't be undone.")
            });
            let footer = div()
                .flex()
                .justify_end()
                .gap_2()
                .child(Self::dialog_button(
                    "cancel-delete",
                    "Cancel",
                    theme,
                    cx,
                    Self::escape,
                ))
                .child(
                    Self::dialog_button(
                        "confirm-delete",
                        if remote { "Delete" } else { "Move to Trash" },
                        theme,
                        cx,
                        Self::delete,
                    )
                    .text_color(theme.danger)
                    .track_focus(&self.last),
                );
            (title, Some((IconName::Trash, theme.danger)), body, footer)
        } else {
            return None;
        };

        Some(
            modal::overlay(
                title,
                lead,
                body.into_any_element(),
                footer.into_any_element(),
                &self.focus,
                &self.last,
                theme,
                false,
                cx,
            )
            .on_action(cx.listener(|this, _: &modal::Cancel, window, cx| {
                cx.stop_propagation();
                this.escape(window, cx);
            }))
            .on_action(cx.listener(|_, _: &modal::Confirm, _, cx| cx.stop_propagation())),
        )
    }

    fn strip(&self, theme: Theme, cx: &Context<Self>) -> gpui::Div {
        let active = self.rows.iter().find(|row| row.active());
        let progress = active.map_or(0., Row::progress);
        let caption = active.map_or_else(
            || {
                if let Some((_, notice)) = self.finder_notice {
                    return notice.into();
                }
                self.rows.last().map_or_else(
                    || "Transfers".into(),
                    |row| status_label(row.status, row.errors),
                )
            },
            |row| {
                if let Some(purpose) = row.staging {
                    return format!("{} · {:.0} %", purpose.caption(), progress * 100.);
                }
                match &row.file {
                    Some((index, file)) => {
                        let verb = match row.direction {
                            Direction::Upload => Cow::Borrowed("Uploading"),
                            Direction::Download => Cow::Borrowed("Downloading"),
                            Direction::Relay => Cow::Owned(format!(
                                "Copying {}",
                                row.relay.as_deref().unwrap_or_default()
                            )),
                        };
                        let name = file
                            .file_name()
                            .unwrap_or(file.as_os_str())
                            .to_string_lossy();
                        let speed = format!("{:.1}", row.speed);
                        format!(
                            "{verb} {index} of {} · {name} · {speed} MB/s · {:.0} %",
                            row.totals.files,
                            progress * 100.
                        )
                    }
                    None => row.relay.as_ref().map_or_else(
                        || status_label(row.status, row.errors),
                        |relay| {
                            format!("Copying {relay} · {}", status_label(row.status, row.errors))
                        },
                    ),
                }
            },
        );
        div()
            .flex()
            .flex_col()
            .flex_none()
            .when(
                !self.rows.is_empty() || self.error.is_some() || self.finder_notice.is_some(),
                |strip| {
                    strip
                        .border_t_1()
                        .border_color(theme.border)
                        .bg(theme.content(theme.raised))
                },
            )
            .when(!self.rows.is_empty(), |strip| {
                strip.child(
                    div()
                        .h(px(36.))
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .child(
                            div()
                                .id("transfer-disclosure")
                                .role(Role::Button)
                                .aria_label("Transfer Queue")
                                .aria_expanded(self.expanded)
                                .tab_index(0)
                                .cursor_pointer()
                                .size(px(26.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(6.))
                                .hover(move |s| s.bg(theme.hover))
                                .child(
                                    icon(if self.expanded {
                                        IconName::ChevronDown
                                    } else {
                                        IconName::ChevronRight
                                    })
                                    .text_color(theme.secondary_text),
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.expanded = !this.expanded;
                                    cx.notify();
                                })),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(caption))
                        .when_some(active, |header, row| {
                            let cancel = row.cancel.clone();
                            header.child(
                                icon_text_button(
                                    "stop-job",
                                    IconName::Close,
                                    "Cancel",
                                    Variant::Secondary,
                                    None,
                                    theme,
                                    move |_, _, _| cancel.cancel(),
                                )
                                .h(px(25.)),
                            )
                        }),
                )
            })
            .when(active.is_some(), |strip| {
                strip.child(
                    div()
                        .mx_2()
                        .mb_1()
                        .h(px(3.))
                        .rounded(px(3.))
                        .bg(theme.selection)
                        .child(
                            // The fill springs to each new value, so it never jumps.
                            div().h_full().rounded(px(3.)).bg(theme.accent).with_spring(
                                "transfer-progress",
                                SpringAnimation::new(SPRING)
                                    .to(progress)
                                    .with_epsilon(0.0005),
                                |fill, progress| fill.w(gpui::relative(progress.clamp(0., 1.))),
                            ),
                        ),
                )
            })
            .when(!self.rows.is_empty(), |strip| {
                let panel = div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("transfer-history")
                            .max_h(px(170.))
                            .overflow_y_scroll()
                            .px_2()
                            .children(self.rows.iter().map(|row| {
                                let (direction, direction_icon) = match row.direction {
                                    Direction::Upload => {
                                        (Cow::Borrowed("Upload"), IconName::Upload)
                                    }
                                    Direction::Download => {
                                        (Cow::Borrowed("Download"), IconName::Download)
                                    }
                                    Direction::Relay => (
                                        Cow::Owned(format!(
                                            "Copy {}",
                                            row.relay.as_deref().unwrap_or_default()
                                        )),
                                        IconName::Copy,
                                    ),
                                };
                                let (status_icon, status_color) = match row.status {
                                    Status::Completed => (Some(IconName::Check), theme.success),
                                    Status::CompletedWithErrors | Status::Error => {
                                        (Some(IconName::Error), theme.danger)
                                    }
                                    Status::Preparing | Status::Running => {
                                        (Some(IconName::Spinner), theme.secondary_text)
                                    }
                                    Status::Queued | Status::Cancelled => {
                                        (None, theme.secondary_text)
                                    }
                                };
                                let files = if row.totals.files == 1 {
                                    "1 file".into()
                                } else {
                                    format!("{} files", row.totals.files)
                                };
                                let bytes = file_metadata::size(&vela_core::Entry {
                                    name: Default::default(),
                                    kind: vela_core::EntryKind::File,
                                    symlink_target_kind: None,
                                    size: Some(row.totals.bytes),
                                    mtime: None,
                                    mode: None,
                                });
                                div()
                                    .border_t_1()
                                    .border_color(theme.border)
                                    .py_1()
                                    .child(
                                        div()
                                            .flex()
                                            .justify_between()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_2()
                                                    .min_w_0()
                                                    .child(
                                                        icon(direction_icon)
                                                            .text_color(theme.secondary_text),
                                                    )
                                                    .child(div().min_w_0().truncate().child(
                                                        format!("{direction} · {files} · {bytes}"),
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .flex()
                                                    .items_center()
                                                    .gap_1()
                                                    .text_color(status_color)
                                                    .when_some(status_icon, |label, name| {
                                                        let glyph = icon(name)
                                                            .size(px(14.))
                                                            .text_color(status_color);
                                                        if name == IconName::Spinner {
                                                            label.child(motion::spin(
                                                                glyph,
                                                                (
                                                                    "transfer-spinner",
                                                                    row.id as usize,
                                                                ),
                                                            ))
                                                        } else {
                                                            label.child(glyph)
                                                        }
                                                    })
                                                    .child(status_label(row.status, row.errors)),
                                            ),
                                    )
                                    .children(row.details.iter().map(|detail| {
                                        div()
                                            .text_size(px(12.))
                                            .text_color(theme.secondary_text)
                                            .child(detail.clone())
                                    }))
                            })),
                    )
                    .child(
                        div().flex().justify_end().p_2().child(
                            button(
                                "clear-jobs",
                                "Clear",
                                Variant::Secondary,
                                theme,
                                cx.listener(|this, _, _, cx| {
                                    this.rows
                                        .retain(|row| row.active() || row.status == Status::Queued);
                                    cx.notify();
                                }),
                            )
                            .h(px(25.)),
                        ),
                    )
                    .into_any_element();
                // The height springs between its two sizes. Nothing is rendered while closed.
                strip.child(
                    div().overflow_hidden().with_spring(
                        "transfer-history-height",
                        SpringAnimation::new(SPRING)
                            .to(px(if self.expanded { HISTORY_HEIGHT } else { 0. }))
                            .with_epsilon(0.5),
                        move |region, height| {
                            region
                                .max_h(height)
                                .when(height > px(0.5), move |region| region.child(panel))
                        },
                    ),
                )
            })
            .when_some(
                self.finder_notice
                    .filter(|_| active.is_some() || self.rows.is_empty()),
                |strip, (_, notice)| {
                    strip.child(
                        div()
                            .px_2()
                            .py_1()
                            .text_size(px(12.))
                            .text_color(theme.secondary_text)
                            .child(notice),
                    )
                },
            )
            .when_some(self.error.clone(), |strip, error| {
                strip.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .p_2()
                        .text_color(theme.danger)
                        .child(
                            icon(IconName::Error)
                                .mt(px(2.))
                                .self_start()
                                .text_color(theme.danger),
                        )
                        .child(div().flex_1().min_w_0().whitespace_normal().child(error))
                        .child(
                            icon_button(
                                "dismiss-error",
                                "Close",
                                IconName::Close,
                                Variant::Secondary,
                                theme,
                                cx.listener(|this, _, _, cx| {
                                    this.error = None;
                                    cx.notify();
                                }),
                            )
                            .self_start()
                            .w(px(28.))
                            .px_0(),
                        ),
                )
            })
    }
}

impl Render for Transfers {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.strip(Theme::current(window, cx), cx)
    }
}

pub struct TransferOverlay {
    transfers: Entity<Transfers>,
}

impl TransferOverlay {
    pub fn new(transfers: Entity<Transfers>, cx: &mut Context<Self>) -> Self {
        cx.observe(&transfers, |_, _, cx| cx.notify()).detach();
        Self { transfers }
    }
}

impl Render for TransferOverlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(window, cx);
        self.transfers.update(cx, |queue, cx| {
            let Some(dialog) = queue.dialog(theme, cx) else {
                return div().into_any_element();
            };
            if !queue.focus.contains_focused(window, cx) {
                let weak = cx.entity().downgrade();
                window.on_next_frame(move |window, cx| {
                    let _ = weak.update(cx, |queue, cx| {
                        if queue.deletion.is_some() || !queue.conflicts.is_empty() {
                            queue.previous = window.focused(cx);
                            queue.focus.focus(window, cx);
                        }
                    });
                });
            }
            gpui::deferred(dialog).with_priority(2).into_any_element()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_status_and_progress() {
        assert_eq!(status_label(Status::Queued, 0), "Queued");
        assert_eq!(
            status_label(Status::CompletedWithErrors, 2),
            "Completed with errors (2)"
        );
        assert_eq!(
            ratio(
                40,
                Totals {
                    files: 1,
                    bytes: 100
                },
                0
            ),
            0.4
        );
        assert_eq!(ratio(0, Totals { files: 2, bytes: 0 }, 1), 0.5);
        assert_eq!(
            ratio(
                100,
                Totals {
                    files: 1,
                    bytes: 50
                },
                0
            ),
            1.
        );
    }
}
