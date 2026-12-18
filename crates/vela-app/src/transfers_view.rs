use std::{
    borrow::Cow,
    collections::{BTreeSet, HashMap},
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant, SystemTime},
};

use gpui::{
    AnimationExt, App, Context, Entity, FocusHandle, FontWeight, ListAlignment, ListSizingBehavior,
    ListState, Render, Role, SpringAnimation, WeakEntity, Window, div, list, prelude::*, px,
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
    permissions_dialog::PermissionsDialog,
    theme::Theme,
};

/// Tall enough for the history list and its button.
const HISTORY_HEIGHT: f32 = 240.;
/// Height of a one-line strip notice, set by its dismiss button.
const NOTICE_HEIGHT: f32 = 30.;
/// Line height of notice text, as the window sets it.
const NOTICE_LINE: f32 = 18.;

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
                // Uploads read from the local disk; the other sources are remote.
                let source = if matches!(self.direction, Direction::Upload) {
                    source.display().to_string()
                } else {
                    vela_core::path::remote_text(&source).into_owned()
                };
                self.details.push(format!("{source} · {reason}"));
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

fn remove_row(rows: &mut Vec<Row>, indices: &mut HashMap<JobId, usize>, id: JobId) -> bool {
    let Some(index) = indices.remove(&id) else {
        return false;
    };
    rows.remove(index);
    for (position, row) in rows.iter().enumerate().skip(index) {
        indices.insert(row.id, position);
    }
    true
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
    row_indices: HashMap<JobId, usize>,
    history: Option<HistoryState>,
    history_dirty: bool,
    frame_pending: bool,
    dialog_revision: u64,
    expanded: bool,
    conflicts: Vec<PendingConflict>,
    deletion: Option<Deletion>,
    apply_all: bool,
    focus: FocusHandle,
    last: FocusHandle,
    previous: Option<FocusHandle>,
    error: Option<String>,
    finder_notice: Option<(Instant, gpui::SharedString)>,
    permissions: Option<Entity<PermissionsDialog>>,
}

impl Transfers {
    pub fn new(session: Session, cx: &mut Context<Self>) -> Self {
        Self {
            session,
            rows: Vec::new(),
            row_indices: HashMap::new(),
            history: None,
            history_dirty: false,
            frame_pending: false,
            dialog_revision: 0,
            expanded: dev::transfer_expanded(),
            conflicts: Vec::new(),
            deletion: None,
            apply_all: false,
            focus: cx.focus_handle(),
            last: cx.focus_handle().tab_stop(true),
            previous: None,
            error: None,
            finder_notice: None,
            permissions: None,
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
                    this.push_row(Row {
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

            while let Ok(first) = job.events.recv().await {
                let result = this.update_in(cx, |this, window, cx| {
                    let mut event = first;
                    let mut immediate = false;
                    let finished = loop {
                        if dev::logging() {
                            dev::log(format_args!("job {id}: {event:?}"));
                        }
                        match &event {
                            Event::Item {
                                destination: Some(path),
                                ..
                            } => {
                                if let Some(parent) = path.parent() {
                                    changed.insert(parent.to_owned());
                                }
                            }
                            Event::Progress { .. } | Event::File { .. } | Event::Item { .. } => {}
                            _ => immediate = true,
                        }
                        let finished = matches!(event, Event::Finished(_));
                        if let Event::Conflict(conflict) = event {
                            this.push_conflict(PendingConflict {
                                job: Some(id),
                                conflict,
                                allow_overwrite: true,
                            });
                            break false;
                        }
                        this.update_row(id, event);
                        if finished {
                            this.remove_job_conflicts(id);
                            this.restore_focus(window, cx);
                            break true;
                        }
                        let Ok(next) = job.events.try_recv() else {
                            break false;
                        };
                        event = next;
                    };
                    if immediate {
                        cx.notify();
                    } else {
                        this.notify_next_frame(window, cx);
                    }
                    finished
                });
                match result {
                    Ok(true) => break,
                    Ok(false) => {}
                    Err(_) => {
                        job.cancel.cancel();
                        return;
                    }
                }
            }
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(row) = this.row_mut(id)
                    && matches!(
                        row.status,
                        Status::Queued | Status::Preparing | Status::Running
                    )
                {
                    row.status = Status::Error;
                    row.details
                        .push("The session ended during the transfer.".into());
                    this.history_dirty = true;
                    this.remove_job_conflicts(id);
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
        self.push_row(Row {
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

    /// Drops the row of a speculative drag stage that nobody asked to see: one
    /// the user's drop made redundant, or one too large to offer outside Vela.
    pub fn discard_stage(&mut self, id: JobId, cx: &mut Context<Self>) {
        if remove_row(&mut self.rows, &mut self.row_indices, id) {
            self.history_dirty = true;
            cx.notify();
        }
    }

    fn push_row(&mut self, row: Row) {
        self.row_indices.insert(row.id, self.rows.len());
        self.rows.push(row);
        self.history_dirty = true;
    }

    fn row_mut(&mut self, id: JobId) -> Option<&mut Row> {
        self.rows.get_mut(*self.row_indices.get(&id)?)
    }

    fn update_row(&mut self, id: JobId, event: Event) -> bool {
        let Some(row) = self.row_mut(id) else {
            return false;
        };
        let details = row.details.len();
        row.update(event);
        self.history_dirty |= details != row.details.len();
        true
    }

    fn notify_next_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.frame_pending {
            return;
        }
        self.frame_pending = true;
        let weak = cx.weak_entity();
        window.on_next_frame(move |_, cx| {
            let _ = weak.update(cx, |this, cx| {
                this.frame_pending = false;
                cx.notify();
            });
        });
    }

    pub fn stage_event(
        &mut self,
        id: JobId,
        event: Event,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let coalesce = matches!(
            event,
            Event::File { .. } | Event::Progress { .. } | Event::Item { .. }
        );
        if self.update_row(id, event) {
            if coalesce {
                self.notify_next_frame(window, cx);
            } else {
                cx.notify();
            }
        }
    }

    fn push_conflict(&mut self, conflict: PendingConflict) {
        self.conflicts.push(conflict);
        self.dialog_revision += 1;
    }

    fn remove_job_conflicts(&mut self, id: JobId) {
        let original = self.conflicts.len();
        self.conflicts.retain(|pending| pending.job != Some(id));
        if self.conflicts.len() != original {
            self.dialog_revision += 1;
        }
    }

    pub fn finder_error(&mut self, error: String, cx: &mut Context<Self>) {
        self.finder_notice = None;
        self.error = Some(error);
        cx.notify();
    }

    #[cfg(all(test, unix))]
    pub fn notice(&self) -> Option<&str> {
        self.finder_notice
            .as_ref()
            .map(|(_, notice)| notice.as_ref())
    }

    pub fn finder_notice(
        &mut self,
        notice: impl Into<gpui::SharedString>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let shown = Instant::now();
        self.finder_notice = Some((shown, notice.into()));
        cx.notify();
        let timer = cx.background_executor().timer(Duration::from_secs(5));
        cx.spawn_in(window, async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |this, cx| {
                if this
                    .finder_notice
                    .as_ref()
                    .is_some_and(|(timestamp, _)| *timestamp == shown)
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
            self.dialog_revision += 1;
            cx.notify();
        }
    }

    /// Opens the Permissions dialog unless another dialog is showing.
    pub fn open_permissions(
        &mut self,
        target: crate::permissions_dialog::Target,
        pane: WeakEntity<Pane>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<PermissionsDialog>> {
        if self.permissions.is_some() || self.deletion.is_some() || !self.conflicts.is_empty() {
            return None;
        }
        let transfers = cx.weak_entity();
        let dialog = cx.new(|cx| PermissionsDialog::new(target, pane, transfers, window, cx));
        self.permissions = Some(dialog.clone());
        self.dialog_revision += 1;
        cx.notify();
        Some(dialog)
    }

    pub(crate) fn close_permissions(&mut self, cx: &mut Context<Self>) {
        if self.permissions.take().is_some() {
            self.dialog_revision += 1;
            cx.notify();
        }
    }

    #[cfg(all(test, unix))]
    pub(crate) fn permissions(&self) -> Option<&Entity<PermissionsDialog>> {
        self.permissions.as_ref()
    }

    /// Shows per-item failures in the error banner, as moves do, and a stop or
    /// skipped-link note as a transient notice.
    pub(crate) fn report_permissions(
        &mut self,
        error: Option<String>,
        notice: Option<String>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.error = error;
        if let Some(notice) = notice {
            self.finder_notice(notice, window, cx);
        }
        cx.notify();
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
            self.dialog_revision += 1;
        }
        self.restore_focus(window, cx);
        cx.notify();
    }

    pub fn move_paths(
        &mut self,
        source: Source,
        files: crate::pane::MoveFiles,
        pane: WeakEntity<Pane>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let executor = cx.background_executor().clone();
        let crate::pane::MoveFiles {
            sources,
            folder,
            also_refresh,
        } = files;
        cx.spawn_in(window, async move |this, cx| {
            let outcome = move_paths::run(
                source,
                sources,
                folder,
                &executor,
                |conflict, allow_overwrite| {
                    this.update(cx, |this, cx| {
                        this.push_conflict(PendingConflict {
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
                if let Some(peer) = also_refresh {
                    let changed =
                        crate::pane::FilesChanged(outcome.parents.iter().cloned().collect());
                    let _ = peer.update(cx, |peer, cx| peer.refresh_peer(&changed, window, cx));
                }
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
        self.dialog_revision += 1;
        self.restore_focus(window, cx);
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            deletion.paths.sort();
            let parents: BTreeSet<_> = deletion
                .paths
                .iter()
                .filter_map(|path| path.parent())
                .map(|parent| parent.to_owned())
                .collect();
            let errors = if matches!(deletion.source, Source::Local) {
                executor
                    .spawn(async move {
                        let mut trash = vela_core::local::TrashBatch::default();
                        let mut removed: Vec<PathBuf> = Vec::new();
                        let mut errors = Vec::new();
                        for path in deletion.paths {
                            if removed.iter().any(|parent| path.starts_with(parent)) {
                                continue;
                            }
                            match trash.trash(&path) {
                                Ok(_) => removed.push(path),
                                Err(error) => errors.push(format!("{} · {error}", path.display())),
                            }
                        }
                        errors
                    })
                    .await
            } else {
                let mut removed: Vec<PathBuf> = Vec::new();
                let mut errors = Vec::new();
                for path in deletion.paths {
                    if removed.iter().any(|parent| path.starts_with(parent)) {
                        continue;
                    }
                    match deletion.source.delete(path.clone(), &executor).await {
                        Ok(()) => removed.push(path),
                        Err(error) => errors
                            .push(format!("{} · {error}", vela_core::path::remote_text(&path))),
                    }
                }
                errors
            };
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
            if self.deletion.take().is_some() {
                self.dialog_revision += 1;
            }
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
        self.dialog_revision += 1;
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
                if let Some((_, notice)) = &self.finder_notice {
                    return notice.to_string();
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
                                .tooltip(crate::context_menu::tooltip(if self.expanded {
                                    "Hide Transfers"
                                } else {
                                    "Show Transfers"
                                }))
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
                let queue = cx.weak_entity();
                // The height springs between its two sizes. Nothing is rendered while closed.
                strip.child(
                    div().overflow_hidden().with_spring(
                        "transfer-history-height",
                        SpringAnimation::new(SPRING)
                            .to(px(if self.expanded { HISTORY_HEIGHT } else { 0. }))
                            .with_epsilon(0.5),
                        move |region, height| {
                            region.max_h(height).when(height > px(0.5), move |region| {
                                region.child(TransferHistory { queue, theme })
                            })
                        },
                    ),
                )
            })
            .when_some(
                self.finder_notice
                    .clone()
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
                // The 30 px dismiss button sets the height of a one-line notice. The
                // icon is centred in that height and the text sits half a line
                // below its top, so a wrapped message keeps both on its first line.
                strip.child(
                    div()
                        .flex()
                        .items_start()
                        .gap_2()
                        .px_2()
                        .py_1()
                        .text_color(theme.danger)
                        .child(
                            div()
                                .h(px(NOTICE_HEIGHT))
                                .flex_none()
                                .flex()
                                .items_center()
                                .child(icon(IconName::Error).text_color(theme.danger)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .py(px((NOTICE_HEIGHT - NOTICE_LINE) / 2.))
                                .line_height(px(NOTICE_LINE))
                                .whitespace_normal()
                                .child(error),
                        )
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
                            .tooltip(crate::context_menu::tooltip("Dismiss"))
                            .w(px(28.))
                            .px_0(),
                        ),
                )
            })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HistoryItem {
    job: JobId,
    detail: Option<usize>,
    has_bottom_pad: bool,
}

impl HistoryItem {
    fn for_job(job: JobId, details: usize) -> impl Iterator<Item = Self> {
        (0..=details).map(move |index| Self {
            job,
            detail: index.checked_sub(1),
            has_bottom_pad: index == details,
        })
    }
}

struct HistoryState {
    list: ListState,
    items: Rc<[HistoryItem]>,
}

#[derive(IntoElement)]
struct TransferHistory {
    queue: WeakEntity<Transfers>,
    theme: Theme,
}

impl RenderOnce for TransferHistory {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        self.queue
            .update(cx, |queue, cx| {
                let history = queue.history.get_or_insert_with(|| HistoryState {
                    list: ListState::new(0, ListAlignment::Top, px(170.)),
                    items: Rc::from([]),
                });
                if std::mem::take(&mut queue.history_dirty) {
                    let items: Rc<[_]> = queue
                        .rows
                        .iter()
                        .flat_map(|row| HistoryItem::for_job(row.id, row.details.len()))
                        .collect();
                    let prefix = history
                        .items
                        .iter()
                        .zip(items.iter())
                        .take_while(|(old, new)| old == new)
                        .count();
                    let suffix = history.items[prefix..]
                        .iter()
                        .rev()
                        .zip(items[prefix..].iter().rev())
                        .take_while(|(old, new)| old == new)
                        .count();
                    history.list.splice(
                        prefix..history.items.len() - suffix,
                        items.len() - prefix - suffix,
                    );
                    history.items = items;
                }
                let items = history.items.clone();
                let entity = cx.entity().downgrade();
                let history = list(history.list.clone(), move |index, _, cx| {
                    let Some(entity) = entity.upgrade() else {
                        return div().into_any_element();
                    };
                    let queue = entity.read(cx);
                    let item = items[index];
                    let row = &queue.rows[queue.row_indices[&item.job]];
                    if let Some(detail) = item.detail {
                        div()
                            .text_size(px(12.))
                            .text_color(theme.secondary_text)
                            .when(item.has_bottom_pad, |row| row.pb_1())
                            .child(row.details[detail].clone())
                            .into_any_element()
                    } else {
                        history_heading(row, item.has_bottom_pad, theme).into_any_element()
                    }
                })
                .with_sizing_behavior(ListSizingBehavior::Infer)
                .max_h(px(170.))
                .px_2();
                div()
                    .flex()
                    .flex_col()
                    .child(div().id("transfer-history").child(history))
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
                                    this.row_indices = this
                                        .rows
                                        .iter()
                                        .enumerate()
                                        .map(|(i, row)| (row.id, i))
                                        .collect();
                                    this.history_dirty = true;
                                    cx.notify();
                                }),
                            )
                            .h(px(25.)),
                        ),
                    )
            })
            .unwrap_or_else(|_| div())
    }
}

fn history_heading(row: &Row, has_bottom_pad: bool, theme: Theme) -> gpui::Div {
    let (direction, direction_icon) = match row.direction {
        Direction::Upload => (Cow::Borrowed("Upload"), IconName::Upload),
        Direction::Download => (Cow::Borrowed("Download"), IconName::Download),
        Direction::Relay => (
            Cow::Owned(format!("Copy {}", row.relay.as_deref().unwrap_or_default())),
            IconName::Copy,
        ),
    };
    let (status_icon, status_color) = match row.status {
        Status::Completed => (Some(IconName::Check), theme.success),
        Status::CompletedWithErrors | Status::Error => (Some(IconName::Error), theme.danger),
        Status::Preparing | Status::Running => (Some(IconName::Spinner), theme.secondary_text),
        Status::Queued | Status::Cancelled => (None, theme.secondary_text),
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
        uid: None,
        gid: None,
        owner_name: None,
        group_name: None,
    });
    div()
        .border_t_1()
        .border_color(theme.border)
        .pt_1()
        .when(has_bottom_pad, |row| row.pb_1())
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
                        .child(icon(direction_icon).text_color(theme.secondary_text))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .child(format!("{direction} · {files} · {bytes}")),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_color(status_color)
                        .when_some(status_icon, |label, name| {
                            let glyph = icon(name).size(px(14.)).text_color(status_color);
                            if name == IconName::Spinner {
                                label.child(motion::spin(
                                    glyph,
                                    ("transfer-spinner", row.id as usize),
                                ))
                            } else {
                                label.child(glyph)
                            }
                        })
                        .child(status_label(row.status, row.errors)),
                ),
        )
}

impl Render for Transfers {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.strip(Theme::current(window, cx), cx)
    }
}

pub struct TransferOverlay {
    transfers: Entity<Transfers>,
    revision: u64,
}

impl TransferOverlay {
    pub fn new(transfers: Entity<Transfers>, cx: &mut Context<Self>) -> Self {
        let revision = transfers.read(cx).dialog_revision;
        cx.observe(&transfers, |this, queue, cx| {
            let revision = queue.read(cx).dialog_revision;
            if this.revision != revision {
                this.revision = revision;
                cx.notify();
            }
        })
        .detach();
        Self {
            transfers,
            revision,
        }
    }
}

impl Render for TransferOverlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(window, cx);
        self.transfers.update(cx, |queue, cx| {
            let Some(dialog) = queue.dialog(theme, cx) else {
                return match queue.permissions.clone() {
                    Some(permissions) => gpui::deferred(permissions)
                        .with_priority(2)
                        .into_any_element(),
                    None => div().into_any_element(),
                };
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
    fn history_row_identity_changes_when_bottom_padding_moves() {
        let heading = HistoryItem::for_job(1, 0).next().unwrap();
        let first: Vec<_> = HistoryItem::for_job(1, 1).collect();
        let second: Vec<_> = HistoryItem::for_job(1, 2).collect();

        assert!(heading.has_bottom_pad);
        assert_ne!(heading, first[0]);
        assert!(!first[0].has_bottom_pad);
        assert_eq!(first[0], second[0]);
        assert!(first[1].has_bottom_pad);
        assert_ne!(first[1], second[1]);
        assert!(!second[1].has_bottom_pad);
        assert!(second[2].has_bottom_pad);
    }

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

    fn stage_row(id: JobId) -> Row {
        Row {
            id,
            direction: Direction::Download,
            relay: None,
            staging: Some(Purpose::Drag),
            status: Status::Preparing,
            totals: Totals::default(),
            file: None,
            bytes: 0,
            started: None,
            speed: 0.,
            errors: 0,
            details: Vec::new(),
            cancel: transfer::Cancel::default(),
        }
    }

    #[test]
    fn removing_a_row_keeps_the_others_addressable() {
        let mut rows: Vec<_> = (1..=4).map(stage_row).collect();
        let mut indices: HashMap<_, _> = rows
            .iter()
            .enumerate()
            .map(|(index, row)| (row.id, index))
            .collect();

        assert!(remove_row(&mut rows, &mut indices, 2));
        assert!(!remove_row(&mut rows, &mut indices, 2));
        assert_eq!(rows.iter().map(|row| row.id).collect::<Vec<_>>(), [1, 3, 4]);
        for row in &rows {
            assert_eq!(rows[indices[&row.id]].id, row.id);
        }
        assert!(!indices.contains_key(&2));
    }
}
