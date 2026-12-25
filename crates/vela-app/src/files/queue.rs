//! Every transfer of every server. The rows live in the workspace, so they
//! outlive the connection that ran them: what a lost connection left undone
//! stays listed with its reason and can be retried once its servers are back.
//! Jobs run on worker threads, which hand their events back in batches so a
//! fast transfer redraws once per poll instead of once per event.

use std::{
    collections::{BTreeSet, HashSet},
    path::PathBuf,
    sync::Arc,
    time::{Instant, SystemTime},
};

use rune::Tx;
use vela_core::{
    Session,
    config::Server,
    path::remote_text,
    text::visible,
    transfer::{
        Answer, Cancel, Choice, Conflict, Direction, Event, ItemResult, Job, JobId, Leftovers,
        Spec, Status, Totals,
    },
};

use super::{desk::DESK, edits::EditJob, finder::Purpose, staging, transfers::TransferOrigin};
use crate::{
    dev,
    worker::Inbox,
    workspace::{Connection, Workspace},
};

/// Finished rows kept in the list; the oldest go first.
const FINISHED: usize = 50;
/// Items whose problem a row lists.
const PROBLEMS: usize = 100;

/// The server a connection was opened to. Editing its entry changes neither
/// the connection nor what its transfers were for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub id: String,
    pub name: String,
    host: String,
    port: u16,
    user: String,
}

impl Endpoint {
    pub fn new(server: &Server) -> Self {
        Self {
            id: server.id.clone(),
            name: server.display_name().to_owned(),
            host: server.host.clone(),
            port: server.port,
            user: server.user.clone(),
        }
    }

    /// The same account on the same machine, whatever its name is now.
    fn matches(&self, other: &Self) -> bool {
        (&self.id, &self.host, self.port, &self.user)
            == (&other.id, &other.host, other.port, &other.user)
    }
}

/// Where a transfer reads from or writes to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    Computer,
    Server(Endpoint),
}

impl Place {
    pub fn name(&self) -> &str {
        match self {
            Self::Computer => "This computer",
            Self::Server(server) => &server.name,
        }
    }

    fn server(&self) -> Option<&Endpoint> {
        match self {
            Self::Computer => None,
            Self::Server(server) => Some(server),
        }
    }
}

/// What a row was asked to do, to do it again.
struct Request {
    spec: Spec,
    /// `spec.sources`, to find the one an item belongs to.
    roots: HashSet<PathBuf>,
    /// The pane that shows the result.
    pane: u64,
    leftovers: Leftovers,
    /// Files prepared for a paste, kept until they have been copied.
    staged: Option<Arc<staging::Directory>>,
}

/// An item that was skipped or failed, and why.
pub struct Problem {
    pub path: String,
    pub reason: String,
    pub failed: bool,
}

pub struct Row {
    pub key: u64,
    /// The server whose Files view started it.
    owner: String,
    pub from: Place,
    pub to: Place,
    pub direction: Direction,
    pub staging: Option<Purpose>,
    pub status: Status,
    pub totals: Totals,
    pub file: Option<(usize, PathBuf)>,
    pub bytes: u64,
    started: Option<Instant>,
    pub speed: f64,
    pub finished: Option<SystemTime>,
    pub problems: Vec<Problem>,
    /// Problems past the ones listed.
    pub more_problems: usize,
    pub expanded: bool,
    name: String,
    job: Option<JobId>,
    /// Counts the runs, so that events of an earlier one are told apart.
    attempt: u64,
    cancel: Cancel,
    /// The user stopped it. A transfer that ends as canceled without this was
    /// stopped by its connection.
    stopping: bool,
    request: Option<Request>,
    done: HashSet<PathBuf>,
    failed: HashSet<PathBuf>,
    /// Something failed that belongs to no source in particular.
    failed_whole: bool,
    /// The server that was selected when the user asked for this again or for
    /// its question: its page shows the conflicts, as the row's own servers do.
    follow: Option<String>,
}

/// Whether a row can run again.
#[derive(Debug, PartialEq, Eq)]
pub enum Retry {
    No,
    Ready,
    /// Not now, and why.
    Blocked(String),
}

impl Row {
    fn new(owner: &str, from: Place, to: Place, direction: Direction, cancel: Cancel) -> Self {
        Self {
            key: 0,
            owner: owner.to_owned(),
            from,
            to,
            direction,
            staging: None,
            status: Status::Queued,
            totals: Totals::default(),
            file: None,
            bytes: 0,
            started: None,
            speed: 0.,
            finished: None,
            problems: Vec::new(),
            more_problems: 0,
            expanded: false,
            name: String::new(),
            job: None,
            attempt: 0,
            cancel,
            stopping: false,
            request: None,
            done: HashSet::new(),
            failed: HashSet::new(),
            failed_whole: false,
            follow: None,
        }
    }

    pub fn active(&self) -> bool {
        matches!(self.status, Status::Preparing | Status::Running)
    }

    pub fn finished(&self) -> bool {
        !self.active() && self.status != Status::Queued
    }

    pub fn failed(&self) -> bool {
        matches!(self.status, Status::CompletedWithErrors | Status::Error)
    }

    /// What it copies: the item's name, or how many there are.
    pub fn name(&self) -> &str {
        match self.staging {
            None => &self.name,
            Some(Purpose::Copy) if self.status == Status::Completed => "Prepared to copy",
            Some(Purpose::Drag) if self.status == Status::Completed => "Prepared to drag",
            Some(Purpose::Share) if self.status == Status::Completed => "Prepared to share",
            Some(purpose) => purpose.caption(),
        }
    }

    pub fn involves(&self, id: &str) -> bool {
        [&self.from, &self.to]
            .into_iter()
            .filter_map(|place| place.server())
            .any(|server| server.id == id)
    }

    pub fn progress(&self) -> f32 {
        ratio(
            self.bytes,
            self.totals,
            self.file
                .as_ref()
                .map_or(0, |(index, _)| index.saturating_sub(1)),
        )
    }

    /// The main reason it failed, or was not all copied.
    pub fn reason(&self) -> Option<&Problem> {
        self.problems
            .iter()
            .find(|problem| problem.failed)
            .or(self.problems.first())
    }

    fn problem(&mut self, path: String, reason: &str, failed: bool) {
        if self.problems.len() >= PROBLEMS {
            self.more_problems += 1;
            return;
        }
        self.problems.push(Problem {
            path,
            reason: one_line(reason),
            failed,
        });
    }

    fn fail(&mut self, reason: &str) {
        self.status = Status::Error;
        self.finished = Some(SystemTime::now());
        self.failed_whole = true;
        self.problems.insert(
            0,
            Problem {
                path: String::new(),
                reason: one_line(reason),
                failed: true,
            },
        );
    }

    fn update(&mut self, event: Event) {
        match event {
            // One stopped before its job was accepted hears that it queued.
            Event::Status(Status::Queued) if self.stopping => {}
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
            Event::Item { source, result, .. } => self.item(source, result),
            Event::Finished(summary) => self.finish(summary.status),
            Event::Conflict(_) | Event::SizeLimit(_) => {}
        }
    }

    fn item(&mut self, source: PathBuf, result: ItemResult) {
        let failed = matches!(result, ItemResult::Failed(_) | ItemResult::Incomplete(_));
        if let Some(request) = &self.request {
            let root = source
                .ancestors()
                .find(|path| request.roots.contains(*path));
            match root {
                Some(root) if failed => {
                    self.failed.insert(root.to_owned());
                }
                // A folder is done only once the whole job is.
                Some(root) if root == source && result != ItemResult::Directory => {
                    self.done.insert(source.clone());
                }
                None if failed => self.failed_whole = true,
                _ => {}
            }
        }
        if let ItemResult::Failed(reason)
        | ItemResult::Incomplete(reason)
        | ItemResult::Skipped(reason) = result
        {
            // Uploads read from the local disk; the other sources are remote.
            let path = if self.direction == Direction::Upload {
                source.display().to_string()
            } else {
                remote_text(&source).into_owned()
            };
            // The server's own words: "permission denied".
            let mut chars = reason.chars();
            let reason: String = chars
                .next()
                .into_iter()
                .flat_map(char::to_uppercase)
                .chain(chars)
                .collect();
            self.problem(visible(&path).into_owned(), &reason, failed);
        }
    }

    fn finish(&mut self, status: Status) {
        self.status = status;
        self.finished = Some(SystemTime::now());
        if status == Status::Cancelled && self.request.is_some() && self.remaining().is_empty() {
            // The end came after the last file.
            self.status = Status::Completed;
        } else if status == Status::Cancelled && !self.stopping {
            let server = if self.direction == Direction::Download {
                &self.from
            } else {
                &self.to
            };
            self.fail(&format!("{} disconnected", server.name()));
        }
        // It went through every source, so those without a failure are done.
        if matches!(status, Status::Completed | Status::CompletedWithErrors)
            && !self.failed_whole
            && let Some(request) = &self.request
        {
            self.done.extend(
                request
                    .spec
                    .sources
                    .iter()
                    .filter(|source| !self.failed.contains(*source))
                    .cloned(),
            );
        }
        if self.status == Status::Completed {
            self.request = None;
        }
    }

    /// The sources that are not known to be copied, or skipped by choice.
    fn remaining(&self) -> Vec<PathBuf> {
        self.request
            .iter()
            .flat_map(|request| &request.spec.sources)
            .filter(|source| !self.done.contains(*source))
            .cloned()
            .collect()
    }

    /// Back to how a new row starts, with the same operation.
    fn restart(&mut self) {
        let sources = self.remaining();
        if let Some(request) = &mut self.request {
            request.roots = sources.iter().cloned().collect();
            request.spec.sources = sources;
        }
        self.attempt += 1;
        self.status = Status::Queued;
        self.totals = Totals::default();
        self.file = None;
        self.bytes = 0;
        self.started = None;
        self.speed = 0.;
        self.finished = None;
        self.problems.clear();
        self.more_problems = 0;
        self.job = None;
        self.cancel = Cancel::default();
        self.stopping = false;
        self.done.clear();
        self.failed.clear();
        self.failed_whole = false;
        self.name = self.request.as_ref().map(title).unwrap_or_default();
    }
}

/// A message on one line, with its hidden characters written out.
pub fn one_line(message: &str) -> String {
    let lines: Vec<_> = message.lines().map(visible).collect();
    lines.join(": ")
}

fn title(request: &Request) -> String {
    match request.spec.sources.as_slice() {
        [path] => {
            let name = path.file_name().unwrap_or(path.as_os_str());
            visible(&name.to_string_lossy()).into_owned()
        }
        sources => format!("{} items", sources.len()),
    }
}

pub fn ratio(bytes: u64, totals: Totals, files: usize) -> f32 {
    if totals.bytes > 0 {
        (bytes as f32 / totals.bytes as f32).clamp(0., 1.)
    } else if totals.files > 0 {
        (files as f32 / totals.files as f32).clamp(0., 1.)
    } else {
        0.
    }
}

pub struct Question {
    pub row: u64,
    pub conflict: Conflict,
}

#[derive(Default)]
pub struct Queue {
    pub rows: Vec<Row>,
    /// The conflicts that wait for an answer, oldest first.
    pub questions: Vec<Question>,
    /// "Apply to all" in the conflict on screen.
    pub apply_all: bool,
    /// The server each connection was opened to.
    endpoints: std::collections::HashMap<String, Endpoint>,
    next_key: u64,
    pub inbox: Inbox<EditJob>,
}

impl Queue {
    pub fn new(inbox: Inbox<EditJob>) -> Self {
        Self {
            inbox,
            ..Default::default()
        }
    }

    pub fn row(&self, key: u64) -> Option<&Row> {
        self.rows.iter().find(|row| row.key == key)
    }

    pub fn row_mut(&mut self, key: u64) -> Option<&mut Row> {
        self.rows.iter_mut().find(|row| row.key == key)
    }

    /// The row's events of its run `attempt`, unless it went or runs again.
    fn run_mut(&mut self, key: u64, attempt: u64) -> Option<&mut Row> {
        self.row_mut(key).filter(|row| row.attempt == attempt)
    }

    fn push(&mut self, mut row: Row) -> u64 {
        self.next_key += 1;
        row.key = self.next_key;
        self.rows.push(row);
        self.next_key
    }

    /// Whether the row waits for an answer about a conflict.
    pub fn waiting(&self, key: u64) -> bool {
        self.questions.iter().any(|question| question.row == key)
    }

    /// Forgets the oldest finished rows past [`FINISHED`], never a failed one.
    fn trim(&mut self) {
        let settled = |row: &Row| row.finished() && !row.failed();
        let mut extra = self.rows.iter().filter(|row| settled(row)).count();
        self.rows.retain(|row| {
            let drop = settled(row) && extra > FINISHED;
            extra -= usize::from(drop);
            !drop
        });
    }

    /// Clear: forgets every transfer that is over.
    pub fn clear(&mut self) {
        self.rows.retain(|row| !row.finished());
    }

    pub fn dismiss(&mut self, key: u64) {
        self.rows.retain(|row| row.key != key || !row.finished());
    }

    pub fn cancel(&mut self, key: u64) {
        let Some(row) = self.row_mut(key).filter(|row| !row.finished()) else {
            return;
        };
        row.stopping = true;
        row.cancel.cancel();
        // One that waits for its turn is over at once; the queue skips it.
        if row.status == Status::Queued {
            row.finish(Status::Cancelled);
        }
        self.questions.retain(|question| question.row != key);
    }

    fn stage_row(&mut self, id: JobId) -> Option<&mut Row> {
        self.rows
            .iter_mut()
            .find(|row| row.staging.is_some() && row.job == Some(id))
    }
}

impl Workspace {
    /// Remembers what the connection `id` is to, before its Files view starts.
    pub fn queue_connected(&mut self, id: &str) {
        if let Some(server) = self.servers.iter().find(|server| server.id == id) {
            self.queue
                .endpoints
                .insert(id.to_owned(), Endpoint::new(server));
        }
    }

    /// The connection `id` ended. What it was preparing for the clipboard or a
    /// drag went with it; its transfers report their own end.
    pub fn queue_disconnected(&mut self, id: &str) {
        self.queue
            .rows
            .retain(|row| row.staging.is_none() || row.owner != id);
    }

    fn session(&self, id: &str) -> Option<&Session> {
        match self.connections.get(id) {
            Some(Connection::Connected { session, .. }) => Some(session),
            _ => None,
        }
    }

    /// The server `session` belongs to, `owner` first.
    fn place(&self, session: &Session, owner: &str) -> Place {
        let holds = |id: &str| {
            self.session(id)
                .is_some_and(|open| open.same_connection(session))
        };
        let id = if holds(owner) {
            owner
        } else {
            self.connections
                .keys()
                .map(String::as_str)
                .find(|id| holds(id))
                .unwrap_or(owner)
        };
        let endpoint = self.queue.endpoints.get(id).cloned();
        Place::Server(endpoint.unwrap_or_else(|| Endpoint {
            id: id.to_owned(),
            name: id.to_owned(),
            host: String::new(),
            port: 0,
            user: String::new(),
        }))
    }

    /// Lists a transfer that `owner`'s Files view asked for and queues it on
    /// its session. Its pane `pane` refreshes the folders it changed.
    pub fn start_transfer(&mut self, owner: &str, origin: TransferOrigin, spec: Spec, pane: u64) {
        let (session, relay, staged) = match origin {
            TransferOrigin::Session(session) => (session, None, None),
            TransferOrigin::StagedUpload(session, directory) => (session, None, Some(directory)),
            TransferOrigin::Relay {
                source,
                destination,
                ..
            } => (destination, Some(source), None),
        };
        let place = self.place(&session, owner);
        let (from, to) = match spec.direction {
            Direction::Upload => (Place::Computer, place),
            Direction::Download => (place, Place::Computer),
            Direction::Relay => {
                let source = relay.as_ref().expect("relay source");
                (self.place(source, owner), place)
            }
        };
        let mut row = Row::new(owner, from, to, spec.direction, Cancel::default());
        let request = Request {
            roots: spec.sources.iter().cloned().collect(),
            spec,
            pane,
            leftovers: Leftovers::default(),
            staged,
        };
        row.name = title(&request);
        row.request = Some(request);
        if owner == DESK {
            // The page it was asked for on shows its questions.
            row.follow = self.selected.clone();
        }
        let key = self.queue.push(row);
        self.run_transfer(key, session, relay);
    }

    fn run_transfer(&mut self, key: u64, session: Session, relay: Option<Session>) {
        let Some(row) = self.queue.row(key) else {
            return;
        };
        let Some(request) = &row.request else {
            return;
        };
        let attempt = row.attempt;
        let (spec, pane) = (request.spec.clone(), request.pane);
        let leftovers = request.leftovers.clone();
        // The queued upload owns the staged paths until it stops using them.
        let staged = request.staged.clone();
        let destination = row.to.server().map(|server| server.id.clone());
        self.queue.inbox.spawn_with("transfer", move |inbox| {
            let _staged = staged;
            let mut changed = BTreeSet::from([spec.destination.clone()]);
            let job = crate::worker::block_on(session.retry_transfer(spec, relay, leftovers));
            let mut over = false;
            match job {
                Err(error) => {
                    let error = error.to_string();
                    inbox.push(Box::new(move |ws: &mut Workspace, _: &mut Tx| {
                        if let Some(row) = ws.queue.run_mut(key, attempt) {
                            row.fail(&error);
                        }
                    }));
                    return;
                }
                Ok(job) => {
                    let (id, cancel) = (job.id, job.cancel.clone());
                    inbox.push(Box::new(move |ws: &mut Workspace, _: &mut Tx| {
                        match ws.queue.run_mut(key, attempt) {
                            Some(row) if !row.stopping => {
                                row.job = Some(id);
                                row.cancel = cancel;
                            }
                            _ => cancel.cancel(),
                        }
                    }));
                    while !over && let Some(events) = batch(&job) {
                        for event in &events {
                            if let Event::Item {
                                destination: Some(path),
                                ..
                            } = event
                                && let Some(parent) = path.parent()
                            {
                                changed.insert(parent.to_owned());
                            }
                            over |= matches!(event, Event::Finished(_));
                        }
                        inbox.push(Box::new(move |ws: &mut Workspace, _: &mut Tx| {
                            ws.queue.events(key, attempt, events);
                        }));
                    }
                }
            }
            inbox.push(Box::new(move |ws: &mut Workspace, _: &mut Tx| {
                ws.queue.ended(key, attempt);
                ws.refresh_transferred(pane, destination.as_deref(), changed);
            }));
        });
    }

    /// Shows what a transfer changed in its pane or, once that went with its
    /// connection, in the panes of the same place.
    fn refresh_transferred(&mut self, pane: u64, server: Option<&str>, changed: BTreeSet<PathBuf>) {
        if let Some(pane) = self.file_pane_mut(pane) {
            pane.refresh_changed(changed, None);
            return;
        }
        let changed: Vec<PathBuf> = changed.into_iter().collect();
        self.refresh_folders(server, &changed);
    }

    /// Lists `folders` again in every pane that shows `server`, or this computer.
    pub fn refresh_folders(&mut self, server: Option<&str>, folders: &[PathBuf]) {
        for (_, files) in self.all_files_mut() {
            for pane in files.panes_mut() {
                if pane.server_id.as_deref() == server {
                    pane.refresh_peer(folders);
                }
            }
        }
    }

    /// Whether `row` can run again now.
    pub fn retry_state(&self, row: &Row) -> Retry {
        if !(row.failed() || row.status == Status::Cancelled)
            || row.request.is_none()
            || row.remaining().is_empty()
        {
            return Retry::No;
        }
        for server in [&row.from, &row.to]
            .into_iter()
            .filter_map(|place| place.server())
        {
            if self.session(&server.id).is_none() {
                return Retry::Blocked(format!("{} isn't connected", server.name));
            }
            if !self
                .queue
                .endpoints
                .get(&server.id)
                .is_some_and(|open| open.matches(server))
            {
                return Retry::Blocked(format!(
                    "{} now points to another account or host",
                    server.name
                ));
            }
        }
        Retry::Ready
    }

    /// Runs what the row has left again, between the same places, asking about
    /// conflicts as the first time.
    pub fn retry_transfer(&mut self, key: u64) {
        let Some(row) = self.queue.row(key) else {
            return;
        };
        if self.retry_state(row) != Retry::Ready {
            return;
        }
        let session = |place: &Place| {
            place
                .server()
                .and_then(|server| self.session(&server.id))
                .cloned()
        };
        let (from, to) = (session(&row.from), session(&row.to));
        let (target, relay) = match row.direction {
            Direction::Upload => (to, None),
            Direction::Download => (from, None),
            Direction::Relay => (to, from),
        };
        let Some(target) = target else {
            return;
        };
        let follow = self.selected.clone();
        if let Some(row) = self.queue.row_mut(key) {
            row.restart();
            row.follow = follow;
        }
        self.run_transfer(key, target, relay);
    }

    /// Answer…: shows the row's question here.
    pub fn ask_here(&mut self, key: u64) {
        let follow = self.selected.clone();
        if let Some(row) = self.queue.row_mut(key) {
            row.follow = follow;
        }
        // The one asked for goes first.
        if let Some(index) = self.queue.questions.iter().position(|q| q.row == key) {
            let question = self.queue.questions.remove(index);
            self.queue.questions.insert(0, question);
        }
    }

    /// The question the selected server's page shows: about its own transfers,
    /// or one the user asked for there. The others wait in Activity.
    pub fn shown_question(&self) -> Option<&Question> {
        let selected = self.selected.as_deref()?;
        self.queue.questions.iter().find(|question| {
            self.queue.row(question.row).is_some_and(|row| {
                row.owner == selected
                    || row.involves(selected)
                    || row.follow.as_deref() == Some(selected)
            })
        })
    }

    pub fn answer_question(&mut self, key: u64, choice: Choice) {
        let apply_to_all = std::mem::take(&mut self.queue.apply_all);
        let Some(index) = self.queue.questions.iter().position(|q| q.row == key) else {
            return;
        };
        if choice == Choice::Cancel
            && let Some(row) = self.queue.row_mut(key)
        {
            row.stopping = true;
        }
        self.queue.questions.remove(index).conflict.answer(Answer {
            choice,
            apply_to_all,
        });
    }

    /// Applies the transfers' events. True when anything changed.
    pub fn poll_queue(&mut self, tx: &mut Tx) -> bool {
        let jobs = self.queue.inbox.take();
        let changed = !jobs.is_empty();
        for job in jobs {
            job(self, tx);
        }
        changed
    }

    // ----- Copies prepared for the clipboard or a drag -----

    pub fn track_stage(&mut self, owner: &str, id: JobId, cancel: Cancel, purpose: Purpose) {
        let session = if owner == DESK {
            self.desk_session()
        } else {
            self.session(owner)
        };
        let place = session.map_or(Place::Computer, |session| self.place(session, owner));
        let mut row = Row::new(owner, place, Place::Computer, Direction::Download, cancel);
        row.staging = Some(purpose);
        row.job = Some(id);
        self.queue.push(row);
    }

    pub fn stage_event(&mut self, id: JobId, event: Event) {
        let Some(row) = self.queue.stage_row(id) else {
            return;
        };
        let over = matches!(&event, Event::Finished(_));
        row.stopping |= over;
        row.update(event);
        if over {
            self.queue.trim();
        }
    }

    /// Drops the row of a speculative drag stage that nobody asked to see: one
    /// the user's drop made redundant, or one too large to offer outside Vela.
    pub fn discard_stage(&mut self, id: JobId) {
        self.queue
            .rows
            .retain(|row| row.staging.is_none() || row.job != Some(id));
    }
}

/// The next events, all that are ready at once. `None` once the job is gone.
fn batch(job: &Job) -> Option<Vec<Event>> {
    let mut events = vec![crate::worker::block_on(job.events.recv()).ok()?];
    while let Ok(next) = job.events.try_recv() {
        events.push(next);
    }
    Some(events)
}

impl Queue {
    fn events(&mut self, key: u64, attempt: u64, events: Vec<Event>) {
        for event in events {
            let Some(row) = self.run_mut(key, attempt) else {
                return;
            };
            if dev::logging() {
                dev::log(format_args!("job {}: {event:?}", row.job.unwrap_or(0)));
            }
            if let Event::Conflict(conflict) = event {
                self.questions.push(Question { row: key, conflict });
                continue;
            }
            row.update(event);
        }
    }

    fn ended(&mut self, key: u64, attempt: u64) {
        let Some(row) = self.run_mut(key, attempt) else {
            return;
        };
        if !row.finished() {
            // The connection died before the job could say how it ended.
            row.finish(Status::Cancelled);
        }
        self.questions.retain(|question| question.row != key);
        self.trim();
    }
}

#[cfg(all(test, unix))]
#[path = "queue_tests.rs"]
mod tests;
