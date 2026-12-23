//! The transfer queue under the Files view. Jobs run on worker threads, which
//! hand their events back in batches so a fast transfer redraws once per poll
//! instead of once per event.

use std::{
    borrow::Cow,
    collections::{BTreeSet, HashMap},
    ffi::OsStr,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

use rune::{El, Transition, Tx, col, el, row, text};
use vela_core::{
    Session,
    text::visible,
    transfer::{
        Answer, Cancel, Choice, Conflict, Direction, Event, ItemResult, JobId, Spec, Status, Totals,
    },
};

use super::{
    Files, Job,
    finder::{FinderOut, Purpose},
    metadata, move_paths,
    pane::MoveFiles,
    source::Source,
    staging,
};
use crate::{
    App,
    components::{
        button::{ButtonStyle, Variant, button, danger, icon_button, icon_text_button},
        modal, motion,
    },
    dev,
    icons::{IconName, icon, sized},
    theme::{Theme, type_},
    worker::Inbox,
};

/// Tall enough for the history list and its button.
const HISTORY_HEIGHT: f32 = 240.;
/// Height of a one-line strip notice, set by its dismiss button.
const NOTICE_HEIGHT: f32 = 30.;
/// Line height of notice text, as the window sets it.
const NOTICE_LINE: f32 = 18.;
/// How long a transient notice stays.
const NOTICE_TIME: Duration = Duration::from_secs(5);

pub struct Row {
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
    cancel: Cancel,
}

impl Row {
    fn new(id: JobId, direction: Direction, cancel: Cancel) -> Self {
        Self {
            id,
            direction,
            relay: None,
            staging: None,
            status: Status::Queued,
            totals: Totals::default(),
            file: None,
            bytes: 0,
            started: None,
            speed: 0.,
            errors: 0,
            details: Vec::new(),
            cancel,
        }
    }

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
                self.details
                    .push(visible(&format!("{source} · {reason}")).into_owned());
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

pub struct Deletion {
    pub source: Source,
    pub server: Option<String>,
    pub paths: Vec<PathBuf>,
    pub pane: u64,
}

struct PendingConflict {
    job: Option<JobId>,
    conflict: Conflict,
    allow_overwrite: bool,
}

pub enum TransferOrigin {
    Pane,
    Session(Session),
    StagedUpload(Session, Arc<staging::Directory>),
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
    pub expanded: bool,
    conflicts: Vec<PendingConflict>,
    pub deletion: Option<Deletion>,
    apply_all: bool,
    pub error: Option<String>,
    finder_notice: Option<(Instant, String)>,
    pub permissions: Option<super::permissions::PermissionsDialog>,
    inbox: Inbox<Job>,
}

impl Transfers {
    pub fn new(session: Session, inbox: Inbox<Job>) -> Self {
        Self {
            session,
            rows: Vec::new(),
            row_indices: HashMap::new(),
            expanded: dev::transfer_expanded(),
            conflicts: Vec::new(),
            deletion: None,
            apply_all: false,
            error: None,
            finder_notice: None,
            permissions: None,
            inbox,
        }
    }

    pub fn has_dialog(&self) -> bool {
        !self.conflicts.is_empty() || self.deletion.is_some() || self.permissions.is_some()
    }

    pub fn enqueue(&mut self, spec: Spec, target: u64) {
        self.enqueue_using(TransferOrigin::Pane, spec, target);
    }

    /// Queues a transfer; the pane `target` refreshes the folders it changed.
    pub fn enqueue_using(&mut self, origin: TransferOrigin, spec: Spec, target: u64) {
        let default_session = self.session.clone();
        self.inbox.spawn_with("transfer", move |inbox| {
            let direction = spec.direction;
            let mut changed = BTreeSet::from([spec.destination.clone()]);
            let mut staging = None;
            let (job, relay) = crate::worker::block_on(async {
                match origin {
                    TransferOrigin::Pane => (default_session.enqueue_transfer(spec).await, None),
                    TransferOrigin::Session(session) => {
                        (session.enqueue_transfer(spec).await, None)
                    }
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
                }
            });
            // The queued upload owns the staged paths until it stops using them.
            let _staging = staging;
            let job = match job {
                Ok(job) => job,
                Err(error) => {
                    let error = error.to_string();
                    inbox.push(Box::new(move |files: &mut Files, _: &mut Tx| {
                        files.transfers.error = Some(error);
                    }));
                    return;
                }
            };
            let id = job.id;
            let cancel = job.cancel.clone();
            inbox.push(Box::new(move |files: &mut Files, _: &mut Tx| {
                let mut row = Row::new(id, direction, cancel);
                row.relay = relay;
                files.transfers.push_row(row);
            }));
            let mut finished = false;
            while let Ok(first) = crate::worker::block_on(job.events.recv()) {
                let mut events = vec![first];
                while let Ok(next) = job.events.try_recv() {
                    events.push(next);
                }
                for event in &events {
                    if let Event::Item {
                        destination: Some(path),
                        ..
                    } = event
                        && let Some(parent) = path.parent()
                    {
                        changed.insert(parent.to_owned());
                    }
                    finished |= matches!(event, Event::Finished(_));
                }
                inbox.push(Box::new(move |files: &mut Files, _: &mut Tx| {
                    files.transfers.job_events(id, events)
                }));
                if finished {
                    break;
                }
            }
            inbox.push(Box::new(move |files: &mut Files, _: &mut Tx| {
                if let Some(row) = files.transfers.row_mut(id)
                    && matches!(
                        row.status,
                        Status::Queued | Status::Preparing | Status::Running
                    )
                {
                    row.status = Status::Error;
                    row.details
                        .push("The session ended during the transfer.".into());
                    files.transfers.remove_job_conflicts(id);
                }
                if let Some(pane) = files.pane_mut(target) {
                    pane.refresh_changed(changed, None);
                }
            }));
        });
    }

    fn job_events(&mut self, id: JobId, events: Vec<Event>) {
        for event in events {
            if dev::logging() {
                dev::log(format_args!("job {id}: {event:?}"));
            }
            let finished = matches!(event, Event::Finished(_));
            if let Event::Conflict(conflict) = event {
                self.conflicts.push(PendingConflict {
                    job: Some(id),
                    conflict,
                    allow_overwrite: true,
                });
                continue;
            }
            self.update_row(id, event);
            if finished {
                self.remove_job_conflicts(id);
            }
        }
    }

    pub fn track_stage(&mut self, id: JobId, cancel: Cancel, purpose: Purpose) {
        self.error = None;
        self.finder_notice = None;
        let mut row = Row::new(id, Direction::Download, cancel);
        row.staging = Some(purpose);
        self.push_row(row);
    }

    /// Drops the row of a speculative drag stage that nobody asked to see: one
    /// the user's drop made redundant, or one too large to offer outside Vela.
    pub fn discard_stage(&mut self, id: JobId) {
        remove_row(&mut self.rows, &mut self.row_indices, id);
    }

    pub fn stage_event(&mut self, id: JobId, event: Event) {
        self.update_row(id, event);
    }

    fn push_row(&mut self, row: Row) {
        self.row_indices.insert(row.id, self.rows.len());
        self.rows.push(row);
    }

    fn row_mut(&mut self, id: JobId) -> Option<&mut Row> {
        self.rows.get_mut(*self.row_indices.get(&id)?)
    }

    fn update_row(&mut self, id: JobId, event: Event) -> bool {
        let Some(row) = self.row_mut(id) else {
            return false;
        };
        row.update(event);
        true
    }

    fn remove_job_conflicts(&mut self, id: JobId) {
        self.conflicts.retain(|pending| pending.job != Some(id));
    }

    pub fn finder(&mut self, out: FinderOut, tx: &mut Tx) {
        match out {
            FinderOut::Notice(notice) => self.finder_notice(notice, tx),
            FinderOut::Error(error) => {
                self.finder_notice = None;
                self.error = Some(error);
            }
        }
    }

    #[cfg(all(test, unix))]
    pub fn notice(&self) -> Option<&str> {
        self.finder_notice
            .as_ref()
            .map(|(_, notice)| notice.as_str())
    }

    pub fn finder_notice(&mut self, notice: impl Into<String>, tx: &mut Tx) {
        self.finder_notice = Some((Instant::now(), notice.into()));
        tx.wake_after(NOTICE_TIME);
    }

    /// Expires the transient notice. Returns whether anything changed.
    pub fn tick(&mut self) -> bool {
        if self
            .finder_notice
            .as_ref()
            .is_some_and(|(shown, _)| shown.elapsed() >= NOTICE_TIME)
        {
            self.finder_notice = None;
            return true;
        }
        false
    }

    pub fn confirm_delete(&mut self, deletion: Deletion) {
        if !deletion.paths.is_empty() && self.deletion.is_none() {
            self.deletion = Some(deletion);
        }
    }

    /// Shows per-item failures in the error banner, as moves do, and a stop or
    /// skipped-link note as a transient notice.
    pub fn report_permissions(
        &mut self,
        error: Option<String>,
        notice: Option<String>,
        tx: &mut Tx,
    ) {
        self.error = error;
        if let Some(notice) = notice {
            self.finder_notice(notice, tx);
        }
    }

    pub fn answer(&mut self, choice: Choice) {
        if !self.conflicts.is_empty() {
            if choice == Choice::Overwrite && !self.conflicts[0].allow_overwrite {
                return;
            }
            self.conflicts.remove(0).conflict.answer(Answer {
                choice,
                apply_to_all: std::mem::take(&mut self.apply_all),
            });
        }
    }

    /// Moves `files` within `source`, asking about conflicts; `pane` then
    /// refreshes the folders involved.
    pub fn move_paths(&mut self, source: Source, files: MoveFiles, pane: u64) {
        let MoveFiles {
            sources,
            folder,
            also_refresh,
        } = files;
        self.inbox.spawn_with("move", move |inbox| {
            let ask_inbox = inbox.clone();
            let outcome = crate::worker::block_on(move_paths::run(
                source,
                sources,
                folder,
                |conflict, allow_overwrite| {
                    ask_inbox.push(Box::new(move |files: &mut Files, _: &mut Tx| {
                        files.transfers.conflicts.push(PendingConflict {
                            job: None,
                            conflict,
                            allow_overwrite,
                        });
                    }));
                    true
                },
            ));
            inbox.push(Box::new(move |files: &mut Files, _: &mut Tx| {
                files.transfers.error =
                    (!outcome.errors.is_empty()).then(|| outcome.errors.join("\n"));
                if let Some(peer) = also_refresh.and_then(|peer| files.pane_mut(peer)) {
                    let changed: Vec<_> = outcome.parents.iter().cloned().collect();
                    peer.refresh_peer(&changed);
                }
                if let Some(pane) = files.pane_mut(pane) {
                    pane.refresh_after_move(outcome.parents, outcome.moved);
                }
            }));
        });
    }

    pub fn delete(&mut self) {
        let Some(mut deletion) = self.deletion.take() else {
            return;
        };
        self.inbox.spawn("delete", move || {
            deletion.paths.sort();
            let parents: BTreeSet<_> = deletion
                .paths
                .iter()
                .filter_map(|path| path.parent())
                .map(|parent| parent.to_owned())
                .collect();
            let mut removed: Vec<PathBuf> = Vec::new();
            let mut errors = Vec::new();
            if matches!(deletion.source, Source::Local) {
                let mut trash = vela_core::local::TrashBatch::default();
                for path in deletion.paths {
                    if removed.iter().any(|parent| path.starts_with(parent)) {
                        continue;
                    }
                    match trash.trash(&path) {
                        Ok(_) => removed.push(path),
                        Err(error) => errors
                            .push(visible(&format!("{} · {error}", path.display())).into_owned()),
                    }
                }
            } else {
                for path in deletion.paths {
                    if removed.iter().any(|parent| path.starts_with(parent)) {
                        continue;
                    }
                    match crate::worker::block_on(deletion.source.delete(path.clone())) {
                        Ok(()) => removed.push(path),
                        Err(error) => errors.push(
                            visible(&format!(
                                "{} · {error}",
                                vela_core::path::remote_text(&path)
                            ))
                            .into_owned(),
                        ),
                    }
                }
            }
            let pane = deletion.pane;
            Box::new(move |files: &mut Files, _: &mut Tx| {
                files.transfers.error = (!errors.is_empty()).then(|| errors.join("\n"));
                if let Some(pane) = files.pane_mut(pane) {
                    pane.refresh_changed(parents, None);
                }
            })
        });
    }

    /// Escape in a dialog: cancel the job with the conflict, or the deletion.
    pub fn escape(&mut self) {
        if !self.conflicts.is_empty() {
            self.answer(Choice::Cancel);
        } else {
            self.deletion = None;
        }
    }

    pub fn toggle_policy(&mut self) {
        self.apply_all = !self.apply_all;
    }

    /// Clear: forget finished jobs.
    pub fn clear(&mut self) {
        self.rows
            .retain(|row| row.active() || row.status == Status::Queued);
        self.row_indices = self
            .rows
            .iter()
            .enumerate()
            .map(|(i, row)| (row.id, i))
            .collect();
    }

    /// The running transfer's progress and how many transfers failed.
    pub fn activity(&self) -> (Option<f32>, usize) {
        let failed = |row: &&Row| matches!(row.status, Status::CompletedWithErrors | Status::Error);
        (
            self.rows.iter().find(|row| row.active()).map(Row::progress),
            self.rows.iter().filter(failed).count(),
        )
    }

    pub fn cancel_active(&self) {
        if let Some(row) = self.rows.iter().find(|row| row.active()) {
            row.cancel.cancel();
        }
    }
}

/// The strip's caption: the active job's progress, else the last notice or status.
fn caption(queue: &Transfers, active: Option<&Row>, progress: f32) -> String {
    active.map_or_else(
        || {
            if let Some((_, notice)) = &queue.finder_notice {
                return notice.clone();
            }
            queue.rows.last().map_or_else(
                || "Transfers".into(),
                |row| {
                    // Why it failed, while the history that says it is closed.
                    let status = status_label(row.status, row.errors);
                    match row.details.first().filter(|_| !queue.expanded) {
                        Some(reason) => format!("{status} · {}", reason.replace('\n', ": ")),
                        None => status,
                    }
                },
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
                    let name = file.file_name().unwrap_or(file.as_os_str());
                    let name = name.to_string_lossy();
                    let name = visible(&name);
                    let speed = format!("{:.1}", row.speed);
                    format!(
                        "{verb} {index} of {} · {name} · {speed} MB/s · {:.0} %",
                        row.totals.files,
                        progress * 100.
                    )
                }
                None => row.relay.as_ref().map_or_else(
                    || status_label(row.status, row.errors),
                    |relay| format!("Copying {relay} · {}", status_label(row.status, row.errors)),
                ),
            }
        },
    )
}

fn files_mut<'a>(s: &'a mut App, server: &str) -> Option<&'a mut Files> {
    s.ws.files_mut(server)
}

/// The strip under the panes: the active job with Cancel and its progress,
/// the history disclosure, a transient notice and the error banner.
pub fn strip(queue: &Transfers, server: &str, width: f32, t: &Theme) -> El {
    let active = queue.rows.iter().find(|row| row.active());
    let progress = active.map_or(0., Row::progress);
    let caption = caption(queue, active, progress);
    let shown = !queue.rows.is_empty() || queue.error.is_some() || queue.finder_notice.is_some();
    // Its parts come and go one above another, so each has a key and goes at
    // once; the panes take the room it leaves.
    let mut strip = col()
        .key("transfer-strip")
        .child_exit(Transition::none())
        .w_full();
    if shown {
        strip = strip
            .border_sides([1., 0., 0., 0.], t.border)
            .fill(t.content(t.raised));
    }
    if !queue.rows.is_empty() {
        let toggle = server.to_owned();
        let cancel = server.to_owned();
        let label = if queue.expanded {
            "Hide Transfers"
        } else {
            "Show Transfers"
        };
        strip = strip.child(
            row()
                .key("transfer-summary")
                .child_exit(Transition::none())
                .h(36.)
                .items_center()
                .gap(8.)
                .px(8.)
                .child(
                    el().key("transfer-disclosure")
                        .role("button")
                        .label("Transfer Queue")
                        .expanded(queue.expanded)
                        .help(label)
                        .focusable(true)
                        .w(26.)
                        .h(26.)
                        .center()
                        .radius(6.)
                        .ghost_button(t)
                        .child(
                            icon(if queue.expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .color(t.secondary_text),
                        )
                        .on_press(move |s: &mut App| {
                            if let Some(files) = files_mut(s, &toggle) {
                                files.transfers.expanded = !files.transfers.expanded;
                            }
                        }),
                )
                .child(
                    text(caption)
                        .font(type_::BODY)
                        .color(t.text)
                        .grow(1.)
                        .shrink()
                        .min_w(0.)
                        .truncate(),
                )
                .children(active.map(|_| {
                    icon_text_button(
                        "stop-job",
                        IconName::Close,
                        "Cancel",
                        Variant::Secondary,
                        None,
                        t,
                    )
                    .h(25.)
                    .on_press(move |s: &mut App| {
                        if let Some(files) = files_mut(s, &cancel) {
                            files.transfers.cancel_active();
                        }
                    })
                })),
        );
    }
    if active.is_some() {
        let track = (width - 16.).max(0.);
        strip = strip.child(
            el().key("transfer-track")
                .mx(8.)
                .mb(4.)
                .h(3.)
                .radius(3.)
                .fill(t.selection)
                .child(
                    // The fill springs to each new value, so it never jumps.
                    el().key("transfer-progress")
                        .h(3.)
                        .radius(3.)
                        .fill(t.accent)
                        .animated_width(track * progress.clamp(0., 1.), motion::spring()),
                ),
        );
    }
    if !queue.rows.is_empty() {
        // The region takes the history's own height, up to HISTORY_HEIGHT. A
        // closed history is inert and hidden; it stays mounted so closing still
        // animates.
        let mut content = history(queue, server, t);
        if !queue.expanded {
            content = content.inert().a11y_hidden();
        }
        strip = strip.child(
            el().key("transfer-history-region")
                .w_full()
                .max_h(HISTORY_HEIGHT)
                .animated_height_auto(queue.expanded, motion::spring())
                .child(content),
        );
    }
    if let Some((_, notice)) = queue
        .finder_notice
        .as_ref()
        .filter(|_| active.is_some() || queue.rows.is_empty())
    {
        strip = strip.child(
            text(notice.as_str())
                .key("transfer-notice")
                .font(type_::META)
                .color(t.secondary_text)
                .px(8.)
                .py(4.),
        );
    }
    if let Some(error) = &queue.error {
        let dismiss = server.to_owned();
        // The 30 px dismiss button sets the height of a one-line notice. The
        // icon is centred in that height and the text sits half a line
        // below its top, so a wrapped message keeps both on its first line.
        strip = strip.child(
            row()
                .key("transfer-error")
                .items_start()
                .gap(8.)
                .px(8.)
                .py(4.)
                .child(
                    row()
                        .h(NOTICE_HEIGHT)
                        .items_center()
                        .child(icon(IconName::Error).color(t.danger)),
                )
                .child(
                    text(error.as_str())
                        .font(type_::BODY.lh(NOTICE_LINE))
                        .color(t.danger)
                        .grow(1.)
                        .shrink()
                        .min_w(0.)
                        .py((NOTICE_HEIGHT - NOTICE_LINE) / 2.)
                        .wrap(),
                )
                .child(
                    icon_button(
                        "dismiss-error",
                        "Close",
                        IconName::Close,
                        Variant::Secondary,
                        t,
                    )
                    .help("Dismiss")
                    .w(28.)
                    .px(0.)
                    .on_press(move |s: &mut App| {
                        if let Some(files) = files_mut(s, &dismiss) {
                            files.transfers.error = None;
                        }
                    }),
                ),
        );
    }
    strip
}

fn history(queue: &Transfers, server: &str, t: &Theme) -> El {
    let clear = server.to_owned();
    let mut list = col()
        .key("transfer-history")
        .child_exit(Transition::none())
        .w_full()
        .max_h(170.)
        .px(8.)
        .scroll(rune::ScrollSpec::default());
    for row in &queue.rows {
        let details = row.details.len();
        list = list.child(history_heading(row, details == 0, t));
        for (index, detail) in row.details.iter().enumerate() {
            let mut line = text(detail.as_str())
                .key(format!("transfer-job/{}/{index}", row.id))
                .font(type_::META)
                .color(t.secondary_text);
            if index + 1 == details {
                line = line.pb(4.);
            }
            list = list.child(line);
        }
    }
    col().w_full().child(list).child(
        row().w_full().justify_end().padding(8.).child(
            button("clear-jobs", "Clear", Variant::Secondary, t)
                .h(25.)
                .on_press(move |s: &mut App| {
                    if let Some(files) = files_mut(s, &clear) {
                        files.transfers.clear();
                    }
                }),
        ),
    )
}

fn history_heading(item: &Row, has_bottom_pad: bool, t: &Theme) -> El {
    let (direction, direction_icon) = match item.direction {
        Direction::Upload => (Cow::Borrowed("Upload"), IconName::Upload),
        Direction::Download => (Cow::Borrowed("Download"), IconName::Download),
        Direction::Relay => (
            Cow::Owned(format!(
                "Copy {}",
                item.relay.as_deref().unwrap_or_default()
            )),
            IconName::Copy,
        ),
    };
    let (status_icon, status_color) = match item.status {
        Status::Completed => (Some(IconName::Check), t.success),
        Status::CompletedWithErrors | Status::Error => (Some(IconName::Error), t.danger),
        Status::Preparing | Status::Running => (Some(IconName::Spinner), t.secondary_text),
        Status::Queued | Status::Cancelled => (None, t.secondary_text),
    };
    let files = if item.totals.files == 1 {
        "1 file".into()
    } else {
        format!("{} files", item.totals.files)
    };
    let bytes = metadata::format_size(item.totals.bytes);
    let mut heading = col()
        .key(format!("transfer-job/{}", item.id))
        .w_full()
        .border_sides([1., 0., 0., 0.], t.border)
        .pt(4.);
    if has_bottom_pad {
        heading = heading.pb(4.);
    }
    heading.child(
        row()
            .w_full()
            .justify_between()
            .gap(8.)
            .child(
                row()
                    .items_center()
                    .gap(8.)
                    .min_w(0.)
                    .shrink()
                    .child(icon(direction_icon).color(t.secondary_text))
                    .child(
                        text(format!("{direction} · {files} · {bytes}"))
                            .font(type_::BODY)
                            .color(t.text)
                            .shrink()
                            .min_w(0.)
                            .truncate(),
                    ),
            )
            .child(
                row()
                    .child_exit(Transition::none())
                    .items_center()
                    .gap(4.)
                    .children(status_icon.map(|name| {
                        let glyph = sized(name, 14.).key("icon").color(status_color);
                        if name == IconName::Spinner {
                            motion::spin(glyph)
                        } else {
                            glyph
                        }
                    }))
                    .child(
                        text(status_label(item.status, item.errors))
                            .key("label")
                            .font(type_::BODY)
                            .color(status_color),
                    ),
            ),
    )
}

/// A name for a dialog's title, which is one line: the middle of a long one
/// gives way, so the title keeps the extension and what follows the name.
fn short_name(name: &OsStr) -> String {
    let name = name.to_string_lossy();
    let name = visible(&name);
    let length = name.chars().count();
    if length <= 28 {
        return name.into_owned();
    }
    let start: String = name.chars().take(17).collect();
    let end: String = name.chars().skip(length - 10).collect();
    format!("{start}…{end}")
}

fn dialog_button(key: &'static str, label: &'static str, t: &Theme) -> El {
    button(key, label, Variant::Secondary, t)
}

/// The conflict or delete confirmation over the window, if one is pending.
pub fn dialog(queue: &Transfers, server: &str, t: &Theme) -> Option<El> {
    let on = |server: &str, f: fn(&mut Transfers)| {
        let server = server.to_owned();
        move |s: &mut App, _: &mut Tx| {
            if let Some(files) = files_mut(s, &server) {
                f(&mut files.transfers);
            }
        }
    };
    if let Some(pending) = queue.conflicts.first() {
        let conflict = &pending.conflict;
        let now = SystemTime::now().into();
        let metadata_row = |label: &'static str, entry: &vela_core::Entry| {
            row()
                .justify_between()
                .gap(8.)
                .child(text(label).font(type_::BODY_MEDIUM).color(t.text))
                .child(
                    text(format!(
                        "{} · {}",
                        metadata::size(entry),
                        metadata::modified(entry.mtime, now),
                    ))
                    .font(type_::BODY)
                    .color(t.secondary_text)
                    .shrink()
                    .min_w(0.),
                )
        };
        let apply = on(server, Transfers::toggle_policy);
        let body = col()
            .key("transfer-conflict")
            .gap(8.)
            .child(metadata_row("Source", &conflict.source))
            .child(metadata_row("Destination", &conflict.existing))
            .child(
                row()
                    .key("apply-all")
                    .role("checkbox")
                    .label("Apply to all conflicts in this job")
                    .checked(queue.apply_all)
                    .focusable(true)
                    .items_center()
                    .gap(8.)
                    .hover_fill(t.hover)
                    .focus_fill(t.selection)
                    .no_focus_ring()
                    .child(
                        el().w(16.)
                            .h(16.)
                            .center()
                            .radius(4.)
                            .border(1., t.control_border)
                            .children(
                                queue
                                    .apply_all
                                    .then(|| sized(IconName::Check, 12.).color(t.text)),
                            ),
                    )
                    .child(
                        text("Apply to all conflicts in this job")
                            .font(type_::BODY)
                            .color(t.text)
                            .a11y_hidden(),
                    )
                    .on_press(apply),
            );
        let choices = [
            ("Overwrite", Choice::Overwrite),
            ("Skip", Choice::Skip),
            ("Rename", Choice::Rename),
        ];
        // Cancel stands apart from the three answers, first as in every dialog.
        let footer = modal::footer()
            .child_exit(Transition::none())
            .child(dialog_button("cancel-transfer", "Cancel Job", t).on_press({
                let server = server.to_owned();
                move |s: &mut App| {
                    if let Some(files) = files_mut(s, &server) {
                        files.transfers.answer(Choice::Cancel);
                    }
                }
            }))
            .child(el().grow(1.))
            .children(
                choices
                    .into_iter()
                    .filter(|(_, choice)| *choice != Choice::Overwrite || pending.allow_overwrite)
                    .map(|(label, choice)| {
                        let server = server.to_owned();
                        dialog_button(label, label, t).on_press(move |s: &mut App| {
                            if let Some(files) = files_mut(s, &server) {
                                files.transfers.answer(choice);
                            }
                        })
                    }),
            );
        let title = format!(
            "“{}” already exists at the destination",
            short_name(&conflict.existing.name)
        );
        return Some(modal::overlay(
            "transfer-dialog",
            &title,
            Some((IconName::Warning, t.warning)),
            body,
            footer,
            t,
            false,
            on(server, Transfers::escape),
        ));
    }
    let deletion = queue.deletion.as_ref()?;
    let count = deletion.paths.len();
    let items = if let [path] = deletion.paths.as_slice() {
        format!(
            "“{}”",
            short_name(path.file_name().unwrap_or(path.as_os_str()))
        )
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
    let body = col().key("transfer-deletion").children(remote.then(|| {
        text("This action can't be undone.")
            .font(type_::BODY)
            .color(t.danger)
    }));
    // Only what can't be undone takes the danger fill.
    let confirm = if remote {
        danger("confirm-delete", "Delete", t)
    } else {
        button("confirm-delete", "Move to Trash", Variant::Primary, t)
    }
    .on_press(on(server, Transfers::delete));
    let footer = modal::footer()
        .child(dialog_button("cancel-delete", "Cancel", t).on_press(on(server, Transfers::escape)))
        .child(confirm);
    Some(modal::overlay(
        "transfer-dialog",
        &title,
        Some((IconName::Trash, t.danger)),
        body,
        footer,
        t,
        false,
        on(server, Transfers::escape),
    ))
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

    fn stage_row(id: JobId) -> Row {
        let mut row = Row::new(
            id,
            Direction::Download,
            vela_core::transfer::Cancel::default(),
        );
        row.staging = Some(Purpose::Drag);
        row.status = Status::Preparing;
        row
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
