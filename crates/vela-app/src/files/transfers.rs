//! What a Files view does besides copying: moves inside a pane, deletions and
//! their dialogs, and its messages. The transfers it starts go to the
//! [`queue`](super::queue).

use std::{
    collections::BTreeSet,
    ffi::OsStr,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

use rune::{El, Transition, Tx, col, el, row, text};
use vela_core::{
    Session,
    text::visible,
    transfer::{Answer, Cancel, Choice, Conflict, Event, JobId, Spec},
};

use super::{
    Files, Job,
    edits::EditJob,
    finder::{FinderOut, Purpose},
    metadata, move_paths,
    pane::MoveFiles,
    source::Source,
    staging,
};
use crate::{
    App,
    components::{
        button::{Variant, button, danger, icon_button},
        modal,
    },
    icons::{IconName, icon, sized},
    theme::{Theme, type_},
    worker::Inbox,
    workspace::Workspace,
};

/// Height of a one-line strip notice, set by its dismiss button.
const NOTICE_HEIGHT: f32 = 30.;
/// Line height of notice text, as the window sets it.
const NOTICE_LINE: f32 = 18.;
/// How long a transient notice stays.
const NOTICE_TIME: Duration = Duration::from_secs(5);

pub struct Deletion {
    pub source: Source,
    pub server: Option<String>,
    pub paths: Vec<PathBuf>,
    pub pane: u64,
}

/// A conflict of a move inside a pane. Those of transfers are in the queue.
struct PendingConflict {
    pane: u64,
    conflict: Conflict,
    allow_overwrite: bool,
}

pub enum TransferOrigin {
    Session(Session),
    StagedUpload(Session, Arc<staging::Directory>),
    Relay {
        source: Session,
        destination: Session,
    },
}

/// The file operations of one Files view that are not transfers, its messages
/// and its way to the [`Queue`](super::queue::Queue), which has the transfers.
pub struct Transfers {
    owner: String,
    queue: Inbox<EditJob>,
    conflicts: Vec<PendingConflict>,
    pub deletion: Option<Deletion>,
    pub error: Option<String>,
    /// The height of its notice, as laid out.
    error_height: f32,
    finder_notice: Option<(Instant, String)>,
    pub permissions: Option<super::permissions::PermissionsDialog>,
    inbox: Inbox<Job>,
}

impl Transfers {
    pub fn new(inbox: Inbox<Job>) -> Self {
        Self {
            owner: String::new(),
            queue: Inbox::default(),
            conflicts: Vec::new(),
            deletion: None,
            error: None,
            error_height: 0.,
            finder_notice: None,
            permissions: None,
            inbox,
        }
    }

    /// The room the notice of an error takes under the files.
    pub fn banner_height(&self) -> f32 {
        self.error.as_ref().map_or(0., |_| self.error_height)
    }

    /// Names the server whose Files view this is and the queue it hands its
    /// transfers to.
    pub fn attach(&mut self, owner: &str, queue: Inbox<EditJob>) {
        self.owner = owner.to_owned();
        self.queue = queue;
    }

    /// Pane `id` went with its connection: so does what it asked and said.
    pub fn forget_pane(&mut self, id: u64) {
        self.conflicts.retain(|conflict| conflict.pane != id);
        self.deletion.take_if(|deletion| deletion.pane == id);
        self.permissions.take_if(|dialog| dialog.pane() == id);
        self.error = None;
        self.finder_notice = None;
    }

    pub fn has_dialog(&self) -> bool {
        !self.conflicts.is_empty() || self.deletion.is_some() || self.permissions.is_some()
    }

    /// Queues a transfer; the pane `target` refreshes the folders it changed.
    pub fn enqueue_using(&mut self, origin: TransferOrigin, spec: Spec, target: u64) {
        let owner = self.owner.clone();
        self.queue
            .push(Box::new(move |ws: &mut Workspace, _: &mut Tx| {
                ws.start_transfer(&owner, origin, spec, target)
            }));
    }

    pub fn track_stage(&mut self, id: JobId, cancel: Cancel, purpose: Purpose) {
        self.error = None;
        self.finder_notice = None;
        let owner = self.owner.clone();
        self.queue
            .push(Box::new(move |ws: &mut Workspace, _: &mut Tx| {
                ws.track_stage(&owner, id, cancel, purpose)
            }));
    }

    pub fn discard_stage(&mut self, id: JobId) {
        self.queue
            .push(Box::new(move |ws: &mut Workspace, _: &mut Tx| {
                ws.discard_stage(id)
            }));
    }

    pub fn stage_event(&mut self, id: JobId, event: Event) {
        self.queue
            .push(Box::new(move |ws: &mut Workspace, _: &mut Tx| {
                ws.stage_event(id, event)
            }));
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

    /// Answers the first conflict of a move.
    pub fn answer(&mut self, choice: Choice, apply_to_all: bool) {
        if !self.conflicts.is_empty() {
            if choice == Choice::Overwrite && !self.conflicts[0].allow_overwrite {
                return;
            }
            self.conflicts.remove(0).conflict.answer(Answer {
                choice,
                apply_to_all,
            });
        }
    }

    /// Moves `files` within `source`, asking about conflicts; `pane` then
    /// refreshes the folders involved.
    pub fn move_paths(&mut self, source: Source, files: MoveFiles, pane: u64) {
        let MoveFiles { sources, folder } = files;
        self.inbox.spawn_with("move", move |inbox| {
            let ask_inbox = inbox.clone();
            let outcome = crate::worker::block_on(move_paths::run(
                source,
                sources,
                folder,
                |conflict, allow_overwrite| {
                    ask_inbox.push(Box::new(move |files: &mut Files, _: &mut Tx| {
                        files.transfers.conflicts.push(PendingConflict {
                            pane,
                            conflict,
                            allow_overwrite,
                        });
                    }));
                    true
                },
            ));
            inbox.push(Box::new(move |files: &mut Files, _: &mut Tx| {
                // The pane may have gone with its connection.
                let Some(pane) = files.pane_mut(pane) else {
                    return;
                };
                pane.refresh_after_move(outcome.parents, outcome.moved);
                files.transfers.error =
                    (!outcome.errors.is_empty()).then(|| outcome.errors.join("\n"));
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
                        Err(error) => {
                            errors.push(problem(&path.display().to_string(), &error.to_string()))
                        }
                    }
                }
            } else {
                for path in deletion.paths {
                    if removed.iter().any(|parent| path.starts_with(parent)) {
                        continue;
                    }
                    match crate::worker::block_on(deletion.source.delete(path.clone())) {
                        Ok(()) => removed.push(path),
                        Err(error) => errors.push(problem(
                            &vela_core::path::remote_text(&path),
                            &error.to_string(),
                        )),
                    }
                }
            }
            let pane = deletion.pane;
            Box::new(move |files: &mut Files, _: &mut Tx| {
                let Some(pane) = files.pane_mut(pane) else {
                    return;
                };
                pane.refresh_changed(parents, None);
                files.transfers.error = (!errors.is_empty()).then(|| errors.join("\n"));
            })
        });
    }
}

/// A path and what went wrong with it, on one line.
fn problem(path: &str, error: &str) -> String {
    format!("{} · {}", visible(path), super::queue::one_line(error))
}

/// The banner over the dock with the errors of a move, a deletion or a change
/// of permissions.
pub fn banner(files: &Transfers, server: &str, t: &Theme) -> Option<El> {
    let error = files.error.as_ref()?;
    let dismiss = server.to_owned();
    let measured = server.to_owned();
    // The 30 px dismiss button sets the height of a one-line notice. The
    // icon is centred in that height and the text sits half a line below its
    // top, so a wrapped message keeps both on its first line.
    Some(
        row()
            .key("transfer-error")
            .on_layout(move |s: &mut App, rect: [f32; 4]| {
                if let Some(files) = s.ws.files_mut(&measured) {
                    files.transfers.error_height = rect[3];
                }
            })
            .w_full()
            .border_sides([1., 0., 0., 0.], t.border)
            .fill(t.content(t.raised))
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
                    if let Some(files) = s.ws.files_mut(&dismiss) {
                        files.transfers.error = None;
                    }
                }),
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

/// What a conflict on screen belongs to.
#[derive(Clone)]
enum Asker {
    /// A transfer, by its row in the queue.
    Transfer(u64),
    /// A move in this server's Files view.
    Move(String),
}

impl Workspace {
    fn answer_conflict(&mut self, asker: &Asker, choice: Choice) {
        match asker {
            Asker::Transfer(row) => self.answer_question(*row, choice),
            Asker::Move(server) => {
                let all = std::mem::take(&mut self.queue.apply_all);
                if let Some(files) = self.files_mut(server) {
                    files.transfers.answer(choice, all);
                }
            }
        }
    }
}

/// The conflict or delete confirmation over the window, if the page has one to
/// show.
pub fn dialog(ws: &Workspace, t: &Theme) -> Option<El> {
    let page = ws.page_files();
    let server = page.map_or("", |(owner, _)| owner);
    let files = page.map(|(_, files)| &files.transfers);
    if files.is_some_and(|files| files.permissions.is_some()) {
        return None;
    }
    let conflict = match files.and_then(|files| files.conflicts.first()) {
        Some(pending) => Some((
            &pending.conflict,
            pending.allow_overwrite,
            Asker::Move(server.to_owned()),
        )),
        None => ws
            .shown_question()
            .map(|question| (&question.conflict, true, Asker::Transfer(question.row))),
    };
    if let Some((conflict, allow_overwrite, asker)) = conflict {
        let answer = |choice: Choice| {
            let asker = asker.clone();
            move |s: &mut App, _: &mut Tx| s.ws.answer_conflict(&asker, choice)
        };
        let route = match asker {
            Asker::Transfer(row) => ws.queue.row(row),
            Asker::Move(_) => None,
        };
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
        let body = col()
            .key("transfer-conflict")
            .gap(8.)
            .children(route.map(|row| {
                text(format!("{} → {}", row.from.name(), row.to.name()))
                    .font(type_::BODY)
                    .color(t.secondary_text)
                    .truncate()
            }))
            .children(conflict.incomplete.then(|| {
                text("An earlier attempt left this file incomplete.")
                    .font(type_::BODY)
                    .color(t.warning)
                    .wrap()
            }))
            .child(metadata_row("Source", &conflict.source))
            .child(metadata_row("Destination", &conflict.existing))
            .child(
                row()
                    .key("apply-all")
                    .role("checkbox")
                    .label("Apply to all conflicts in this job")
                    .checked(ws.queue.apply_all)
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
                                ws.queue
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
                    .on_press(|s: &mut App| s.ws.queue.apply_all = !s.ws.queue.apply_all),
            );
        let choices = [
            ("Overwrite", Choice::Overwrite),
            ("Skip", Choice::Skip),
            ("Rename", Choice::Rename),
        ];
        // Cancel stands apart from the three answers, first as in every dialog.
        let footer = modal::footer()
            .child_exit(Transition::none())
            .child(
                dialog_button("cancel-transfer", "Cancel Job", t).on_press(answer(Choice::Cancel)),
            )
            .child(el().grow(1.))
            .children(
                choices
                    .into_iter()
                    .filter(|(_, choice)| *choice != Choice::Overwrite || allow_overwrite)
                    .map(|(label, choice)| dialog_button(label, label, t).on_press(answer(choice))),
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
            answer(Choice::Cancel),
        ));
    }
    let deletion = files?.deletion.as_ref()?;
    let on = |server: &str, f: fn(&mut Transfers)| {
        let server = server.to_owned();
        move |s: &mut App, _: &mut Tx| {
            if let Some(files) = s.ws.files_mut(&server) {
                f(&mut files.transfers);
            }
        }
    };
    let keep: fn(&mut Transfers) = |files| files.deletion = None;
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
        .child(dialog_button("cancel-delete", "Cancel", t).on_press(on(server, keep)))
        .child(confirm);
    Some(modal::overlay(
        "transfer-dialog",
        &title,
        Some((IconName::Trash, t.danger)),
        body,
        footer,
        t,
        false,
        on(server, keep),
    ))
}
