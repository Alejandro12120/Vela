//! Recursive file transfers and the session worker's transfer messages.

use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    ffi::{OsStr, OsString},
    io,
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

use openssh_sftp_client::{
    Sftp, UnixTimeStamp,
    error::SftpErrorKind,
    metadata::{MetaData, MetaDataBuilder},
};
use tokio::{fs, io::AsyncSeekExt, task::JoinSet};

use crate::{
    Entry, EntryKind, Error, Session, local,
    path::{join_remote, remote, with_file_name_remote},
    sftp,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Direction {
    Upload,
    Download,
    Relay,
}

#[derive(Clone, Debug)]
pub struct Spec {
    pub direction: Direction,
    pub sources: Vec<PathBuf>,
    pub destination: PathBuf,
}

pub type JobId = u64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Queued,
    Preparing,
    Running,
    Completed,
    CompletedWithErrors,
    Cancelled,
    Error,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Totals {
    pub files: usize,
    pub bytes: u64,
}

#[derive(Debug)]
pub enum Event {
    Status(Status),
    Planned(Totals),
    SizeLimit(u64),
    File {
        index: usize,
        path: PathBuf,
    },
    Progress {
        bytes: u64,
    },
    Item {
        source: PathBuf,
        destination: Option<PathBuf>,
        result: ItemResult,
    },
    Conflict(Conflict),
    Finished(Summary),
}

#[derive(Debug, PartialEq, Eq)]
pub enum ItemResult {
    Copied,
    Directory,
    Skipped(String),
    Failed(String),
    Incomplete(String),
}

#[derive(Debug)]
pub struct Summary {
    pub status: Status,
    pub totals: Totals,
    pub copied: usize,
    pub skipped: usize,
    pub errors: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Choice {
    Overwrite,
    Skip,
    Rename,
    Cancel,
}

#[derive(Clone, Copy, Debug)]
pub struct Answer {
    pub choice: Choice,
    pub apply_to_all: bool,
}

#[derive(Debug)]
pub struct Conflict {
    pub destination: PathBuf,
    pub source: Entry,
    pub existing: Entry,
    /// The existing item is what an earlier attempt of this same transfer left
    /// unfinished when it overwrote it. It is asked even after "apply to all",
    /// unless that choice was to overwrite.
    pub incomplete: bool,
    reply: async_channel::Sender<Answer>,
}

impl Conflict {
    pub fn new(
        destination: PathBuf,
        source: Entry,
        existing: Entry,
    ) -> (Self, async_channel::Receiver<Answer>) {
        let (reply, answer) = async_channel::bounded(1);
        (
            Self {
                destination,
                source,
                existing,
                incomplete: false,
                reply,
            },
            answer,
        )
    }

    pub fn answer(self, answer: Answer) {
        let _ = self.reply.try_send(answer);
    }
}

#[derive(Clone)]
pub struct Cancel {
    flag: Arc<AtomicBool>,
    signal: async_channel::Sender<()>,
}

impl Default for Cancel {
    /// A token no job listens to, for placeholders and tests.
    fn default() -> Self {
        Self {
            flag: Arc::new(AtomicBool::new(false)),
            signal: async_channel::bounded(1).0,
        }
    }
}

impl Cancel {
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Relaxed);
        self.signal.close();
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::Relaxed)
    }

    fn check(&self) -> Result<(), Error> {
        sftp::check_cancel(&self.flag)
    }
}

pub struct Job {
    pub id: JobId,
    pub events: async_channel::Receiver<Event>,
    pub cancel: Cancel,
    /// Hand it to [`Session::retry_transfer`] to run the job again.
    pub leftovers: Leftovers,
}

/// What a job left on the server it wrote to because the connection ended
/// before it could tidy up. A retry removes only the partial files listed here:
/// anyone else's still stop it.
#[derive(Clone, Debug, Default)]
pub struct Leftovers(Arc<Mutex<LeftBehind>>);

#[derive(Debug, Default)]
struct LeftBehind {
    partials: HashSet<PathBuf>,
    /// Files overwritten in place whose new content didn't arrive whole.
    truncated: HashSet<PathBuf>,
}

impl Leftovers {
    fn edit<T>(&self, change: impl FnOnce(&mut LeftBehind) -> T) -> T {
        change(&mut self.0.lock().expect("transfer leftovers"))
    }

    fn is_truncated(&self, path: &Path) -> bool {
        self.edit(|left| left.truncated.contains(path))
    }

    /// Creates the partial file, first removing the one an earlier attempt left.
    async fn create_partial(
        &self,
        sftp: &Sftp,
        part: &Path,
    ) -> Result<openssh_sftp_client::file::File, openssh_sftp_client::Error> {
        if self.edit(|left| left.partials.contains(part)) {
            match sftp.fs().remove_file(remote(part)).await {
                Ok(())
                | Err(openssh_sftp_client::Error::SftpError(SftpErrorKind::NoSuchFile, _)) => {}
                Err(error) => return Err(error),
            }
        }
        // Recorded first: the connection can end with the file already created.
        self.edit(|left| left.partials.insert(part.to_owned()));
        let output = sftp
            .options()
            .write(true)
            .create_new(true)
            .open(remote(part))
            .await;
        if let Err(openssh_sftp_client::Error::SftpError(..)) = &output {
            self.edit(|left| left.partials.remove(part));
        }
        output
    }

    async fn remove_partial(&self, sftp: &Sftp, part: &Path, error: Error) -> Error {
        match sftp.fs().remove_file(remote(part)).await {
            Ok(()) => {
                self.edit(|left| left.partials.remove(part));
                error
            }
            Err(cleanup) => io::Error::other(format!(
                "{error}. Couldn't remove {}: {cleanup}",
                part.display()
            ))
            .into(),
        }
    }
}

#[derive(Clone, Copy)]
enum Endpoint<'a> {
    Local,
    Remote(&'a Sftp),
}

impl Endpoint<'_> {
    /// Remote paths stay POSIX on Windows, where `Path::join` adds `\`.
    fn join(self, base: &Path, name: impl AsRef<Path>) -> PathBuf {
        match self {
            Self::Local => base.join(name),
            Self::Remote(_) => join_remote(base, name),
        }
    }

    fn with_file_name(self, path: &Path, name: impl AsRef<OsStr>) -> PathBuf {
        match self {
            Self::Local => path.with_file_name(name),
            Self::Remote(_) => with_file_name_remote(path, name),
        }
    }
}

#[derive(Default)]
struct CopyProgress {
    bytes: u64,
    directories: Vec<(PathBuf, Option<u32>, Option<SystemTime>)>,
}

type DirectoryMetadata = (PathBuf, Option<u32>, Option<SystemTime>);
type PlanningNode = Result<(Entry, Vec<Entry>), Error>;
type PlannedItem = (PathBuf, PathBuf, Entry);
type PreparedBatch<'a> = VecDeque<(Result<PreparedFile<'a>, Error>, u64)>;
const MAX_TREE_DEPTH: usize = 128;
const MAX_PLAN_ENTRIES: usize = 250_000;
const SMALL_FILE_LIMIT: u64 = 256 * 1024;
const SMALL_FILE_WIDTH: usize = 32;
const SMALL_BATCH_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Clone, Copy)]
enum PlanLimit {
    Depth,
    Entries,
    Size(u64),
}

impl From<PlanLimit> for Error {
    fn from(limit: PlanLimit) -> Self {
        let message = match limit {
            PlanLimit::Depth => "The file tree exceeds the maximum depth of 128.",
            PlanLimit::Entries => "The file tree exceeds the maximum of 250,000 entries.",
            PlanLimit::Size(bytes) => return Error::SizeLimit(bytes),
        };
        io::Error::new(io::ErrorKind::InvalidData, message).into()
    }
}

#[derive(Default)]
struct PlanBudget {
    entries: usize,
    bytes: u64,
    size_limit: Option<u64>,
    failure: Option<PlanLimit>,
}

impl PlanBudget {
    fn check(&self) -> Result<(), Error> {
        self.failure.map_or(Ok(()), |limit| Err(limit.into()))
    }

    fn resolve_size(&mut self, depth: usize, listed: u64, actual: u64) -> Result<(), Error> {
        self.check()?;
        self.bytes = self.bytes.saturating_sub(listed);
        self.visit(depth, false, actual)
    }

    fn visit(&mut self, depth: usize, new_entry: bool, file_size: u64) -> Result<(), Error> {
        self.check()?;
        self.entries += usize::from(new_entry);
        self.bytes = self.bytes.saturating_add(file_size);
        self.failure = if depth > MAX_TREE_DEPTH {
            Some(PlanLimit::Depth)
        } else if self.entries > MAX_PLAN_ENTRIES {
            Some(PlanLimit::Entries)
        } else if self.size_limit.is_some_and(|limit| self.bytes > limit) {
            Some(PlanLimit::Size(self.bytes))
        } else {
            None
        };
        self.check()
    }
}

fn file_size(entry: &Entry) -> u64 {
    if entry.kind == EntryKind::File {
        entry.size.unwrap_or(0)
    } else {
        0
    }
}

pub(crate) struct Work {
    spec: Spec,
    staging_limit: Option<u64>,
    relay_source: Option<Session>,
    leftovers: Leftovers,
    /// The relay's source session ended, which stops the job as a cancel would.
    source_lost: Arc<AtomicBool>,
    events: async_channel::Sender<Event>,
    cancellation: async_channel::Receiver<()>,
    pub(crate) cancel: Cancel,
}

impl Work {
    pub(crate) fn new(
        spec: Spec,
        staging_limit: Option<u64>,
        relay_source: Option<Session>,
        leftovers: Leftovers,
    ) -> (Job, Self) {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let (events, receiver) = async_channel::unbounded();
        let (signal, cancellation) = async_channel::bounded(1);
        let cancel = Cancel {
            flag: Arc::new(AtomicBool::new(false)),
            signal,
        };
        let work = Self {
            spec,
            staging_limit,
            relay_source,
            leftovers: leftovers.clone(),
            source_lost: Arc::default(),
            events,
            cancellation,
            cancel: cancel.clone(),
        };
        let job = Job {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            events: receiver,
            cancel,
            leftovers,
        };
        work.emit(Event::Status(Status::Queued));
        (job, work)
    }

    fn emit(&self, event: Event) {
        let _ = self.events.try_send(event);
    }

    pub(crate) fn cancel_queued(self) {
        self.finish(Status::Cancelled, Totals::default(), 0, 0, 0);
    }

    fn finish(
        &self,
        mut status: Status,
        totals: Totals,
        copied: usize,
        skipped: usize,
        mut errors: usize,
    ) {
        if status == Status::Cancelled && self.source_lost.load(Ordering::Relaxed) {
            status = Status::Error;
            errors += 1;
            self.emit(Event::Item {
                source: self.spec.destination.clone(),
                destination: None,
                result: ItemResult::Failed("The source server disconnected".into()),
            });
        }
        self.emit(Event::Status(status));
        self.emit(Event::Finished(Summary {
            status,
            totals,
            copied,
            skipped,
            errors,
        }));
    }

    pub(crate) async fn run(mut self, sftp: &Sftp) {
        let destination = Endpoint::Remote(sftp);
        match self.spec.direction {
            Direction::Upload => self.run_between(Endpoint::Local, destination).await,
            Direction::Download => self.run_between(destination, Endpoint::Local).await,
            Direction::Relay => {
                let source = self.relay_source.take().expect("relay source");
                let result = tokio::select! {
                    biased;
                    _ = self.cancellation.recv() => {
                        self.cancel_queued();
                        return;
                    }
                    result = source.sftp() => result,
                };
                let channel = match result {
                    Ok(channel) => channel,
                    Err(error) => {
                        self.emit(Event::Item {
                            source: self.spec.destination.clone(),
                            destination: None,
                            result: ItemResult::Failed(error.to_string()),
                        });
                        self.finish(Status::Error, Totals::default(), 0, 0, 1);
                        return;
                    }
                };
                let cancel = self.cancel.clone();
                let lost = self.source_lost.clone();
                let transfer = self.run_between(Endpoint::Remote(&channel), destination);
                tokio::pin!(transfer);
                tokio::select! {
                    _ = &mut transfer => {}
                    _ = source.closed() => {
                        lost.store(!cancel.is_cancelled(), Ordering::Relaxed);
                        cancel.cancel();
                        transfer.await;
                    }
                }
            }
        }
    }

    async fn run_between(self, from: Endpoint<'_>, to: Endpoint<'_>) {
        if self.cancel.check().is_err() {
            self.cancel_queued();
            return;
        }
        if self.spec.sources.is_empty() {
            self.finish(Status::Error, Totals::default(), 0, 0, 1);
            return;
        }

        self.emit(Event::Status(Status::Preparing));
        let mut errors = 0;
        let mut skipped = 0;
        let mut copied = 0;
        let mut totals = Totals::default();
        let mut plan = Vec::new();
        let budget = Arc::new(Mutex::new(PlanBudget {
            size_limit: self.staging_limit,
            ..PlanBudget::default()
        }));
        let mut roots = self.spec.sources.clone();
        roots.sort();
        roots.dedup();
        let mut covered = Vec::<PathBuf>::new();
        for source in roots {
            if self.cancel.check().is_err() {
                break;
            }
            if covered.iter().any(|path| source.starts_with(path)) {
                continue;
            }
            let Some(name) = source.file_name() else {
                errors += 1;
                self.emit(Event::Item {
                    source,
                    destination: None,
                    result: ItemResult::Failed("Invalid source path".into()),
                });
                continue;
            };
            let destination = to.join(&self.spec.destination, name);
            let mut nodes = match from {
                Endpoint::Local => {
                    let path = source.clone();
                    let cancel = self.cancel.clone();
                    let budget = budget.clone();
                    match tokio::task::spawn_blocking(move || local_plan(path, &cancel, &budget))
                        .await
                    {
                        Ok(nodes) => nodes,
                        Err(error) => {
                            HashMap::from([(source.clone(), Err(io::Error::other(error).into()))])
                        }
                    }
                }
                Endpoint::Remote(sftp) => self.remote_plan(sftp, source.clone(), &budget).await,
            };
            let failure = budget.lock().unwrap().failure;
            if let Some(failure) = failure {
                match failure {
                    PlanLimit::Size(bytes) => {
                        totals.bytes = bytes;
                        self.emit(Event::Planned(totals));
                        self.emit(Event::SizeLimit(bytes));
                    }
                    _ => self.emit(Event::Item {
                        source,
                        destination: None,
                        result: ItemResult::Failed(Error::from(failure).to_string()),
                    }),
                }
                self.finish(Status::Error, totals, copied, skipped, errors + 1);
                return;
            }
            let mut pending = vec![(source.clone(), destination, None)];
            while let Some((path, destination, listed)) = pending.pop() {
                if self.cancel.check().is_err() {
                    break;
                }
                let node = match listed {
                    Some(entry) if complete_file(&entry) => Ok((entry, Vec::new())),
                    _ => nodes.remove(&path).unwrap_or_else(|| {
                        Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "Repeated path in source listing",
                        )
                        .into())
                    }),
                };
                let result = match node {
                    Ok((entry, children)) if entry.kind == EntryKind::Directory => {
                        if path == source {
                            covered.push(path.clone());
                        }
                        pending.extend(children.into_iter().rev().map(|entry| {
                            (
                                from.join(&path, &entry.name),
                                to.join(&destination, &entry.name),
                                Some(entry),
                            )
                        }));
                        plan.push((path, destination, entry));
                        continue;
                    }
                    Ok((entry, _)) if entry.kind == EntryKind::File => {
                        totals.files += 1;
                        totals.bytes = totals.bytes.saturating_add(entry.size.unwrap_or(0));
                        plan.push((path, destination, entry));
                        continue;
                    }
                    Ok((entry, _)) => {
                        let reason = match entry.symlink_target_kind {
                            Some(EntryKind::Directory) => "Skipped: link to a folder",
                            None if entry.kind == EntryKind::Symlink => "Skipped: broken link",
                            _ => "Skipped: unsupported file type",
                        };
                        ItemResult::Skipped(reason.into())
                    }
                    Err(error) => ItemResult::Failed(error.to_string()),
                };
                match result {
                    ItemResult::Skipped(_) => skipped += 1,
                    _ => errors += 1,
                }
                self.emit(Event::Item {
                    source: path,
                    destination: None,
                    result,
                });
            }
        }
        self.emit(Event::Planned(totals));
        if self.cancel.check().is_err() {
            self.finish(Status::Cancelled, totals, copied, skipped, errors);
            return;
        }
        if !plan.is_empty()
            && let Err(error) = self.prepare_destination(to).await
        {
            if self.cancel.check().is_err() {
                self.finish(Status::Cancelled, totals, copied, skipped, errors);
            } else {
                self.emit(Event::Item {
                    source: self.spec.destination.clone(),
                    destination: None,
                    result: ItemResult::Failed(error.to_string()),
                });
                self.finish(Status::Error, totals, copied, skipped, errors + 1);
            }
            return;
        }
        self.emit(Event::Status(Status::Running));
        let mut directories = HashMap::<PathBuf, Option<PathBuf>>::new();
        let mut policy = None;
        let mut progress = CopyProgress::default();
        let mut index = 0;
        let mut plan = plan.into_iter();
        let mut prepared = PreparedBatch::new();
        while let Some((source, planned, entry)) = plan.next() {
            if self.cancel.check().is_err() {
                break;
            }
            let directory = entry.kind == EntryKind::Directory;
            if !directory {
                index += 1;
                self.emit(Event::File {
                    index,
                    path: source.clone(),
                });
            }
            let parent = planned.parent().unwrap_or(Path::new(""));
            let target = match directories.get(parent) {
                Some(Some(parent)) => {
                    Some(to.join(parent, planned.file_name().expect("planned child")))
                }
                Some(None) => None,
                None => Some(planned.clone()),
            };
            let result = match target {
                Some(target) => {
                    let mut existing = None;
                    if self.staging_limit.is_none() && prepared.is_empty() && small_file(&entry) {
                        (existing, prepared) = self
                            .prepare_small_batch(
                                (from, to),
                                (&source, &planned, &entry, &target),
                                plan.as_slice(),
                            )
                            .await;
                        if self.cancel.check().is_err() {
                            break;
                        }
                    }
                    if let Some((result, bytes)) = prepared.pop_front() {
                        let result = match result {
                            Ok(part) => part.publish(&target, &self.cancel, true).await,
                            Err(error) => Err(error),
                        };
                        if bytes > 0 && result.is_ok() {
                            progress.bytes = progress.bytes.saturating_add(bytes);
                            self.emit(Event::Progress {
                                bytes: progress.bytes,
                            });
                        }
                        result.map(|result| (Some(target), result))
                    } else {
                        self.copy(
                            (from, to),
                            &source,
                            target,
                            entry,
                            &mut policy,
                            &mut progress,
                            existing,
                        )
                        .await
                    }
                }
                None => Ok((
                    None,
                    ItemResult::Skipped("Skipped: destination folder unavailable".into()),
                )),
            };
            let (destination, result) = match result {
                Ok(item) => item,
                Err(Error::Cancelled) => break,
                Err(Error::SizeLimit(bytes)) => {
                    self.emit(Event::SizeLimit(bytes));
                    self.finish(Status::Error, totals, copied, skipped, errors + 1);
                    return;
                }
                Err(error) => (None, ItemResult::Failed(error.to_string())),
            };
            match &result {
                ItemResult::Copied => copied += 1,
                ItemResult::Directory => {}
                ItemResult::Skipped(_) => skipped += 1,
                ItemResult::Failed(_) | ItemResult::Incomplete(_) => errors += 1,
            }
            if directory {
                directories.insert(
                    planned,
                    destination
                        .clone()
                        .filter(|_| result == ItemResult::Directory),
                );
            }
            self.emit(Event::Item {
                source,
                destination,
                result,
            });
        }
        sftp::join_batch(
            prepared
                .into_iter()
                .filter_map(|(result, _)| result.ok().map(PreparedFile::discard)),
        )
        .await;
        let metadata_errors = match to {
            Endpoint::Local => {
                let cancel = self.cancel.clone();
                let destination = self.spec.destination.clone();
                tokio::task::spawn_blocking(move || {
                    progress
                        .directories
                        .into_iter()
                        .rev()
                        .take_while(|_| cancel.check().is_ok())
                        .filter_map(|(path, _, mtime)| {
                            let mtime = mtime?;
                            std::fs::File::open(&path)
                                .and_then(|file| file.set_modified(mtime))
                                .err()
                                .map(|error| (path, Error::from(error)))
                        })
                        .collect()
                })
                .await
                .unwrap_or_else(|error| vec![(destination, io::Error::other(error).into())])
            }
            Endpoint::Remote(sftp) => {
                self.restore_remote_directories(sftp, progress.directories)
                    .await
            }
        };
        for (directory, error) in metadata_errors {
            errors += 1;
            self.emit(Event::Item {
                source: directory,
                destination: None,
                result: ItemResult::Failed(error.to_string()),
            });
        }
        let status = if self.cancel.check().is_err() {
            Status::Cancelled
        } else if errors == 0 {
            Status::Completed
        } else {
            Status::CompletedWithErrors
        };
        self.finish(status, totals, copied, skipped, errors);
    }

    async fn restore_remote_directories(
        &self,
        sftp: &Sftp,
        directories: Vec<DirectoryMetadata>,
    ) -> Vec<(PathBuf, Error)> {
        let mut levels = BTreeMap::<_, Vec<_>>::new();
        for (index, row) in directories.into_iter().rev().enumerate() {
            levels
                .entry(row.0.components().count())
                .or_default()
                .push((index, row));
        }
        let mut errors = Vec::new();
        'levels: for (_, rows) in levels.into_iter().rev() {
            for batch in rows.chunks(sftp::METADATA_CONCURRENCY) {
                if self.cancel.check().is_err() {
                    break 'levels;
                }
                let done =
                    sftp::join_batch(batch.iter().map(|(index, (path, mode, mtime))| async move {
                        let result = async {
                            if let Some(metadata) = remote_metadata(*mode, *mtime)? {
                                sftp.fs().set_metadata(remote(path), metadata).await?;
                            }
                            Ok::<_, Error>(())
                        }
                        .await;
                        result.err().map(|error| (*index, path.clone(), error))
                    }))
                    .await;
                errors.extend(done.into_iter().flatten());
            }
        }
        errors.sort_unstable_by_key(|(index, _, _)| *index);
        errors
            .into_iter()
            .map(|(_, path, error)| (path, error))
            .collect()
    }

    async fn prepare_destination(&self, to: Endpoint<'_>) -> Result<(), Error> {
        let destination = &self.spec.destination;
        let Endpoint::Remote(sftp) = to else {
            return Ok(fs::create_dir_all(destination).await?);
        };

        let mut fs = sftp.fs();
        let mut missing = Vec::new();
        let mut current = destination.as_path();
        loop {
            self.cancel.check()?;
            match fs.metadata(remote(current)).await {
                Ok(info) if info.file_type().is_some_and(|kind| kind.is_dir()) => break,
                Ok(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::NotADirectory,
                        "The destination isn't a folder",
                    )
                    .into());
                }
                Err(openssh_sftp_client::Error::SftpError(SftpErrorKind::NoSuchFile, _)) => {
                    let Some(parent) = current.parent() else {
                        return Err(io::Error::new(
                            io::ErrorKind::NotFound,
                            "The destination folder doesn't exist",
                        )
                        .into());
                    };
                    missing.push(current);
                    current = if parent.as_os_str().is_empty() {
                        Path::new(".")
                    } else {
                        parent
                    };
                }
                Err(error) => return Err(error.into()),
            }
        }
        for path in missing.into_iter().rev() {
            self.cancel.check()?;
            fs.create_dir(path).await?;
        }
        Ok(())
    }

    async fn remote_plan(
        &self,
        sftp: &Sftp,
        root: PathBuf,
        budget: &Mutex<PlanBudget>,
    ) -> HashMap<PathBuf, PlanningNode> {
        let mut nodes = HashMap::new();
        let mut pending = vec![(root, 0, 0)];
        while !pending.is_empty() && self.cancel.check().is_ok() {
            let start = pending.len().saturating_sub(sftp::METADATA_CONCURRENCY);
            let batch = pending
                .drain(start..)
                .map(|(path, depth, listed_bytes)| async move {
                    let node = async {
                        self.cancel.check()?;
                        budget.lock().unwrap().visit(depth, depth == 0, 0)?;
                        let entry = remote_source(sftp, &path).await?;
                        budget.lock().unwrap().resolve_size(
                            depth,
                            listed_bytes,
                            file_size(&entry),
                        )?;
                        let children = if entry.kind == EntryKind::Directory {
                            let mut children = sftp::read_dir_with(sftp, &path, |child| {
                                self.cancel.check()?;
                                visit_child(budget, depth, child)
                            })
                            .await?;
                            children.sort_unstable_by(|a, b| a.name.cmp(&b.name));
                            children
                        } else {
                            Vec::new()
                        };
                        Ok((entry, children))
                    }
                    .await;
                    (path, depth, node)
                });
            for (path, depth, node) in sftp::join_batch(batch).await {
                if let Ok((_, children)) = &node {
                    pending.extend(children.iter().filter(|entry| !complete_file(entry)).map(
                        |entry| (join_remote(&path, &entry.name), depth + 1, file_size(entry)),
                    ));
                }
                nodes.insert(path, node);
            }
            if budget.lock().unwrap().failure.is_some() {
                break;
            }
        }
        nodes
    }

    async fn existing(&self, to: Endpoint<'_>, path: &Path) -> Result<Option<Entry>, Error> {
        match to {
            Endpoint::Local => match fs::symlink_metadata(path).await {
                Ok(info) => Ok(Some(local_entry(path, &info))),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(error.into()),
            },
            Endpoint::Remote(sftp) => remote_existing(sftp, path).await,
        }
    }

    async fn prepare_small_batch<'a>(
        &self,
        (from, to): (Endpoint<'a>, Endpoint<'a>),
        (source, planned, entry, target): (&Path, &Path, &Entry, &Path),
        rest: &[PlannedItem],
    ) -> (Option<Result<Option<Entry>, Error>>, PreparedBatch<'a>) {
        let parent = target.parent().unwrap_or(Path::new(""));
        let hidden = matches!(to, Endpoint::Remote(_));
        let key = |path: &Path| path.to_string_lossy().to_lowercase();
        let mut batch = vec![(
            source,
            entry,
            target.to_owned(),
            key(target),
            key(&partial_path(target, hidden)),
        )];
        let mut batch_bytes = entry.size.unwrap_or(0);
        for (source, next, entry) in rest.iter().take(SMALL_FILE_WIDTH - 1) {
            if !small_file(entry)
                || next.parent() != planned.parent()
                || batch_bytes.saturating_add(entry.size.unwrap_or(0)) > SMALL_BATCH_BYTES
            {
                break;
            }
            let next = to.join(parent, next.file_name().expect("planned child"));
            let next_key = key(&next);
            let part_key = key(&partial_path(&next, hidden));
            if batch.iter().any(|(_, _, _, target, staged)| {
                *target == next_key || *target == part_key || *staged == next_key
            }) {
                break;
            }
            batch_bytes += entry.size.unwrap_or(0);
            batch.push((source, entry, next, next_key, part_key));
        }
        if batch.len() < 2 {
            return (None, VecDeque::new());
        }
        let mut existing = if matches!(to, Endpoint::Local) {
            let paths: Vec<_> = batch
                .iter()
                .map(|(_, _, target, _, _)| target.clone())
                .collect();
            match tokio::task::spawn_blocking(move || {
                paths
                    .into_iter()
                    .map(|path| match std::fs::symlink_metadata(&path) {
                        Ok(info) => Ok(Some(local_entry(&path, &info))),
                        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                        Err(error) => Err(Error::from(error)),
                    })
                    .collect::<Vec<_>>()
            })
            .await
            {
                Ok(results) => results,
                Err(error) => return (Some(Err(io::Error::other(error).into())), VecDeque::new()),
            }
        } else {
            sftp::join_batch(
                batch
                    .iter()
                    .map(|(_, _, target, _, _)| self.existing(to, target)),
            )
            .await
        };
        let count = existing
            .iter()
            .take_while(|result| matches!(result, Ok(None)))
            .count();
        if count < 2 || self.cancel.check().is_err() {
            return (Some(existing.swap_remove(0)), VecDeque::new());
        }

        // Only the conflict-free prefix is staged. Publish in plan order so
        // the transfer has the same conflict and cancellation boundaries.
        let jobs = batch
            .into_iter()
            .take(count)
            .map(|(source, entry, target, _, _)| async move {
                let bytes = AtomicU64::new(0);
                let report = |done| bytes.store(done, Ordering::Relaxed);
                let metadata = FileMetadata {
                    mode: entry.mode,
                    mtime: entry.mtime,
                    size: entry.size,
                };
                let prepared = self
                    .prepare_file(
                        (from, to),
                        source,
                        &target,
                        FileTarget::Batch,
                        &metadata,
                        &report,
                        0,
                    )
                    .await;
                (prepared, bytes.into_inner())
            });
        (None, sftp::join_batch(jobs).await.into())
    }

    #[allow(clippy::too_many_arguments)]
    async fn copy(
        &self,
        (from, to): (Endpoint<'_>, Endpoint<'_>),
        source: &Path,
        mut target: PathBuf,
        entry: Entry,
        policy: &mut Option<Choice>,
        progress: &mut CopyProgress,
        existing: Option<Result<Option<Entry>, Error>>,
    ) -> Result<(Option<PathBuf>, ItemResult), Error> {
        self.cancel.check()?;
        let directory = entry.kind == EntryKind::Directory;
        let mut overwrite = None;
        let mtime = entry.mtime;
        let mode = entry.mode;
        let metadata = FileMetadata {
            mode,
            mtime,
            size: entry.size,
        };
        let existing = match existing {
            Some(existing) => existing,
            None => self.existing(to, &target).await,
        };
        self.cancel.check()?;
        if let Some(existing) = existing? {
            if self.staging_limit.is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Two items have the same name in the local cache",
                )
                .into());
            }
            if directory && existing.kind == EntryKind::Directory {
                return Ok((Some(target), ItemResult::Directory));
            }
            let kind = existing.kind;
            let existing_mode = existing.mode;
            let incomplete = self.leftovers.is_truncated(&target);
            let applies = |choice: &Choice| !incomplete || *choice == Choice::Overwrite;
            let choice = if let Some(choice) = policy.filter(applies) {
                choice
            } else {
                let (mut conflict, answer) = Conflict::new(target.clone(), entry, existing);
                conflict.incomplete = incomplete;
                self.emit(Event::Conflict(conflict));
                let answer = tokio::select! {
                    _ = self.cancellation.recv() => return Err(Error::Cancelled),
                    answer = answer.recv() => answer,
                };
                let answer = answer.unwrap_or(Answer {
                    choice: Choice::Cancel,
                    apply_to_all: false,
                });
                if answer.apply_to_all {
                    *policy = Some(answer.choice);
                }
                answer.choice
            };
            match choice {
                Choice::Cancel => {
                    self.cancel.cancel();
                    return Err(Error::Cancelled);
                }
                Choice::Skip => {
                    return Ok((
                        None,
                        ItemResult::Skipped("Skipped: item already exists".into()),
                    ));
                }
                Choice::Rename => {
                    let name = target.file_name().expect("planned name").to_owned();
                    for index in 1.. {
                        self.cancel.check()?;
                        target = to.with_file_name(&target, numbered_name(&name, index));
                        if self.existing(to, &target).await?.is_none() {
                            break;
                        }
                    }
                }
                Choice::Overwrite if !directory && kind == EntryKind::File => {
                    overwrite = Some(existing_mode)
                }
                Choice::Overwrite => {
                    return Err(
                        io::Error::other("Can't overwrite an item of a different type").into(),
                    );
                }
            }
        }
        self.cancel.check()?;
        if directory {
            match to {
                Endpoint::Remote(sftp) => sftp.fs().create_dir(remote(&target)).await?,
                Endpoint::Local if self.staging_limit.is_some() => {
                    #[cfg(unix)]
                    fs::DirBuilder::new().mode(0o700).create(&target).await?;
                    #[cfg(windows)]
                    fs::create_dir(&target).await?;
                }
                Endpoint::Local => fs::create_dir(&target).await?,
            }
            if self.spec.direction == Direction::Relay && (mode.is_some() || mtime.is_some()) {
                progress.directories.push((target.clone(), mode, mtime));
            } else if self.staging_limit.is_some() && mtime.is_some() {
                progress.directories.push((target.clone(), None, mtime));
            }
            return Ok((Some(target), ItemResult::Directory));
        }

        let start = progress.bytes;
        let file_progress = Mutex::new((0, Instant::now()));
        let report = |current| {
            let mut progress = file_progress.lock().expect("transfer progress");
            progress.0 = current;
            if progress.1.elapsed() >= Duration::from_millis(50) {
                progress.1 = Instant::now();
                self.emit(Event::Progress {
                    bytes: start.saturating_add(current),
                });
            }
        };
        let result = match self
            .prepare_file(
                (from, to),
                source,
                &target,
                overwrite.map_or(FileTarget::New, FileTarget::Overwrite),
                &metadata,
                &report,
                start,
            )
            .await
        {
            Ok(prepared) => prepared.publish(&target, &self.cancel, false).await,
            Err(error) => Err(error),
        };
        progress.bytes =
            start.saturating_add(file_progress.into_inner().expect("transfer progress").0);
        self.emit(Event::Progress {
            bytes: progress.bytes,
        });
        result.map(|result| (Some(target), result))
    }

    #[allow(clippy::too_many_arguments)]
    async fn prepare_file<'a>(
        &self,
        (from, to): (Endpoint<'a>, Endpoint<'a>),
        source: &Path,
        target: &Path,
        handling: FileTarget,
        metadata: &FileMetadata,
        report: &(dyn Fn(u64) + Send + Sync),
        start: u64,
    ) -> Result<PreparedFile<'a>, Error> {
        match (from, to) {
            (Endpoint::Local, Endpoint::Remote(sftp)) => {
                self.upload(sftp, source, target, handling, *metadata, report)
                    .await
            }
            (Endpoint::Remote(sftp), Endpoint::Local) => {
                self.download(sftp, source, target, handling, *metadata, report, start)
                    .await
            }
            (Endpoint::Remote(from), Endpoint::Remote(to)) => {
                self.relay((from, to), source, target, handling, *metadata, report)
                    .await
            }
            (Endpoint::Local, Endpoint::Local) => unreachable!("local transfers use the file pane"),
        }
    }

    async fn relay<'a>(
        &self,
        (from, to): (&Sftp, &'a Sftp),
        source: &Path,
        target: &Path,
        handling: FileTarget,
        metadata: FileMetadata,
        progress: &(dyn Fn(u64) + Send + Sync),
    ) -> Result<PreparedFile<'a>, Error> {
        let overwrite = matches!(handling, FileTarget::Overwrite(_));
        if overwrite && !to.support_posix_rename() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "The destination server doesn't support atomic overwrite",
            )
            .into());
        }
        let mode = match handling {
            FileTarget::Overwrite(Some(mode)) => Some(mode),
            _ => metadata.mode,
        };
        let metadata = remote_metadata(mode, metadata.mtime)?;
        let part = partial_path(target, true);
        self.cancel.check()?;
        let (source, output) = tokio::join!(
            from.open(remote(source)),
            self.leftovers.create_partial(to, &part)
        );
        let mut source = match source {
            Ok(source) => source,
            Err(error) => {
                if let Ok(output) = output {
                    let _ = output.close().await;
                    return Err(self.leftovers.remove_partial(to, &part, error.into()).await);
                }
                return Err(error.into());
            }
        };
        let mut output = match output {
            Ok(output) => output,
            Err(error) => {
                let _ = source.close().await;
                return Err(error.into());
            }
        };
        let streamed =
            sftp::relay_file(&mut source, &mut output, progress, &self.cancel.flag).await;
        let (source_closed, closed) = tokio::join!(source.close(), output.close());
        let result = async {
            streamed?;
            source_closed?;
            closed?;
            self.cancel.check()?;
            finish_remote_part(
                to,
                &part,
                target,
                metadata,
                matches!(handling, FileTarget::New),
            )
            .await?;
            self.cancel.check()?;
            Ok::<_, Error>(())
        }
        .await;
        match result {
            Ok(()) => Ok(PreparedFile::Remote {
                sftp: to,
                part,
                overwrite,
                leftovers: self.leftovers.clone(),
            }),
            Err(error) => Err(self.leftovers.remove_partial(to, &part, error).await),
        }
    }

    /// Whether `target` can be `source` itself, on a server that is this computer or that
    /// shares its folder. Truncating it would empty the source before it is read, so it is
    /// written over its own length instead.
    async fn may_be_same_file(
        &self,
        source: &fs::File,
        sftp: &Sftp,
        target: &Path,
    ) -> Result<bool, Error> {
        let seconds =
            |time: SystemTime| Some(time.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_secs());
        let source = source.metadata().await?;
        let target = self.existing(Endpoint::Remote(sftp), target).await?;
        Ok(target.is_some_and(|target| {
            target.size == Some(source.len())
                && target.mtime.and_then(seconds) == source.modified().ok().and_then(seconds)
        }))
    }

    async fn upload<'a>(
        &self,
        sftp: &'a Sftp,
        source: &Path,
        target: &Path,
        handling: FileTarget,
        metadata: FileMetadata,
        progress: &(dyn Fn(u64) + Send + Sync),
    ) -> Result<PreparedFile<'a>, Error> {
        let overwrite = matches!(handling, FileTarget::Overwrite(_));
        let FileMetadata { mode, mtime, .. } = metadata;
        let metadata = remote_metadata(mode.filter(|_| !overwrite), mtime)?;
        let part = if overwrite {
            target.to_path_buf()
        } else {
            partial_path(target, true)
        };
        self.cancel.check()?;
        let (mut source, mut output) = if overwrite {
            // Opening an overwrite truncates the file. Validate the source first.
            let source = fs::File::open(source).await?;
            let same = self.may_be_same_file(&source, sftp, target).await?;
            self.cancel.check()?;
            // Recorded first, like a partial file.
            let known = !self
                .leftovers
                .edit(|left| left.truncated.insert(part.clone()));
            let output = sftp
                .options()
                .write(true)
                .create(true)
                .truncate(!same)
                .open(remote(&part))
                .await;
            if let Err(openssh_sftp_client::Error::SftpError(..)) = &output
                && !known
            {
                self.leftovers.edit(|left| left.truncated.remove(&part));
            }
            (source, output?)
        } else {
            let (source, output) = tokio::join!(
                fs::File::open(source),
                self.leftovers.create_partial(sftp, &part)
            );
            match source {
                Ok(source) => (source, output?),
                Err(error) => {
                    if let Ok(output) = output {
                        let _ = output.close().await;
                        return Err(self
                            .leftovers
                            .remove_partial(sftp, &part, error.into())
                            .await);
                    }
                    return Err(error.into());
                }
            }
        };
        let result = async {
            sftp::write_file(&mut source, &mut output, progress, &self.cancel.flag).await?;
            self.cancel.check()?;
            Ok::<_, Error>(())
        }
        .await;
        let closed = output.close().await;
        let result = async {
            result?;
            closed?;
            self.cancel.check()?;
            finish_remote_part(
                sftp,
                &part,
                target,
                metadata,
                matches!(handling, FileTarget::New),
            )
            .await?;
            self.cancel.check()?;
            Ok::<_, Error>(())
        }
        .await;
        match result {
            Ok(()) if overwrite => {
                self.leftovers.edit(|left| left.truncated.remove(&part));
                Ok(PreparedFile::InPlace(ItemResult::Copied))
            }
            Ok(()) => Ok(PreparedFile::Remote {
                sftp,
                part,
                overwrite: false,
                leftovers: self.leftovers.clone(),
            }),
            Err(error) if overwrite => Ok(PreparedFile::InPlace(ItemResult::Incomplete(format!(
                "Incomplete at destination: {error}"
            )))),
            Err(error) => Err(self.leftovers.remove_partial(sftp, &part, error).await),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn download<'a>(
        &self,
        sftp: &Sftp,
        source: &Path,
        target: &Path,
        handling: FileTarget,
        metadata: FileMetadata,
        progress: &(dyn Fn(u64) + Send + Sync),
        start: u64,
    ) -> Result<PreparedFile<'a>, Error> {
        let FileMetadata { mode, mtime, size } = metadata;
        if self.staging_limit.is_none()
            && matches!(handling, FileTarget::Batch)
            && size.is_some_and(|size| size <= SMALL_FILE_LIMIT)
        {
            let mut input = sftp.open(remote(source)).await?;
            let result = async {
                let mut bytes = Vec::with_capacity(size.unwrap_or(0) as usize);
                loop {
                    self.cancel.check()?;
                    let offset = bytes.len() as u64;
                    let chunk = input.read(64 * 1024, Default::default()).await?;
                    let Some(chunk) = chunk else {
                        break;
                    };
                    if chunk.is_empty() {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "SFTP server returned an empty data packet",
                        )
                        .into());
                    }
                    if offset + chunk.len() as u64 > SMALL_FILE_LIMIT {
                        // Fall back to the streaming path if the source grew.
                        return Ok(None);
                    }
                    bytes.extend_from_slice(&chunk);
                    input.seek(io::SeekFrom::Start(bytes.len() as u64)).await?;
                    progress(bytes.len() as u64);
                }
                Ok::<_, Error>(Some(bytes))
            }
            .await;
            let closed = input.close().await;
            let bytes = result?;
            closed?;
            self.cancel.check()?;
            if let Some(bytes) = bytes {
                return Ok(PreparedFile::LocalBuffered {
                    bytes,
                    mode: sanitized_download_mode(mode, self.staging_limit.is_some()),
                    mtime,
                });
            }
        }
        let source = sftp.open(remote(source)).await?;
        let part = partial_path(target, false);
        self.cancel.check()?;
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut output = options.open(&part).await?;
        let partial = LocalPartial(Some(part));
        let budget = self.staging_limit.map(|limit| (start, limit));
        if size.is_some_and(|size| size > sftp::PIPELINE_THRESHOLD) {
            sftp::read_staged(source, &mut output, progress, &self.cancel.flag, budget).await?;
        } else {
            sftp::read_file(
                source,
                &mut output,
                progress,
                &self.cancel.flag,
                budget,
                None,
            )
            .await?;
        }
        let output = output.into_std().await;
        Ok(PreparedFile::Local {
            partial,
            output,
            overwrite: matches!(handling, FileTarget::Overwrite(_)),
            mode: match handling {
                FileTarget::Overwrite(mode) if self.staging_limit.is_none() => mode,
                _ => sanitized_download_mode(mode, self.staging_limit.is_some()),
            },
            mtime,
        })
    }
}

#[derive(Clone, Copy)]
enum FileTarget {
    /// A new destination that will be checked during ordered publication.
    Batch,
    New,
    Overwrite(Option<u32>),
}

#[derive(Clone, Copy)]
struct FileMetadata {
    mode: Option<u32>,
    mtime: Option<SystemTime>,
    size: Option<u64>,
}

enum PreparedFile<'a> {
    LocalBuffered {
        bytes: Vec<u8>,
        mode: Option<u32>,
        mtime: Option<SystemTime>,
    },
    InPlace(ItemResult),
    Remote {
        sftp: &'a Sftp,
        part: PathBuf,
        overwrite: bool,
        leftovers: Leftovers,
    },
    Local {
        // Close before unlink on drop.
        output: std::fs::File,
        partial: LocalPartial,
        overwrite: bool,
        mode: Option<u32>,
        mtime: Option<SystemTime>,
    },
}

impl PreparedFile<'_> {
    async fn publish(
        self,
        target: &Path,
        cancel: &Cancel,
        recheck: bool,
    ) -> Result<ItemResult, Error> {
        match self {
            Self::InPlace(result) => Ok(result),
            Self::Remote {
                sftp,
                part,
                overwrite,
                leftovers,
            } => {
                let result = async {
                    cancel.check()?;
                    if recheck && !overwrite {
                        ensure_remote_free(sftp, target).await?;
                        cancel.check()?;
                    }
                    sftp.fs().rename(remote(&part), remote(target)).await?;
                    Ok(ItemResult::Copied)
                }
                .await;
                match result {
                    Ok(result) => {
                        leftovers.edit(|left| left.partials.remove(&part));
                        Ok(result)
                    }
                    Err(error) => Err(leftovers.remove_partial(sftp, &part, error).await),
                }
            }
            Self::LocalBuffered { bytes, mode, mtime } => {
                let target = target.to_owned();
                let cancel = cancel.clone();
                tokio::task::spawn_blocking(move || {
                    use std::io::Write;
                    cancel.check()?;
                    let part = partial_path(&target, false);
                    let mut options = std::fs::OpenOptions::new();
                    options.write(true).create_new(true);
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::OpenOptionsExt;
                        options.mode(0o600);
                    }
                    let mut output = options.open(&part)?;
                    let mut partial = LocalPartial(Some(part));
                    let written = (|| {
                        output.write_all(&bytes)?;
                        if let Some(mode) = mode {
                            crate::platform::set_file_mode(&output, mode)?;
                        }
                        if let Some(mtime) = mtime {
                            output.set_modified(mtime)?;
                        }
                        Ok::<_, Error>(())
                    })();
                    drop(output);
                    written?;
                    cancel.check()?;
                    local::rename(partial.0.as_ref().expect("owned partial download"), &target)?;
                    drop(partial.0.take());
                    Ok(ItemResult::Copied)
                })
                .await
                .map_err(io::Error::other)?
            }
            Self::Local {
                mut partial,
                output,
                overwrite,
                mode,
                mtime,
            } => {
                let target = target.to_owned();
                let cancel = cancel.clone();
                tokio::task::spawn_blocking(move || {
                    if let Some(mode) = mode {
                        crate::platform::set_file_mode(&output, mode)?;
                    }
                    if let Some(mtime) = mtime {
                        output.set_modified(mtime)?;
                    }
                    drop(output);
                    cancel.check()?;
                    let part = partial.0.as_ref().expect("owned partial download");
                    if overwrite {
                        std::fs::rename(part, target)?;
                    } else {
                        local::rename(part, &target)?;
                    }
                    drop(partial.0.take());
                    Ok(ItemResult::Copied)
                })
                .await
                .map_err(io::Error::other)?
            }
        }
    }

    async fn discard(self) {
        match self {
            Self::Remote {
                sftp,
                part,
                leftovers,
                ..
            } => {
                let _ = leftovers
                    .remove_partial(sftp, &part, Error::Cancelled)
                    .await;
            }
            Self::Local {
                output, partial, ..
            } => {
                let _ = tokio::task::spawn_blocking(move || {
                    drop(output);
                    drop(partial);
                })
                .await;
            }
            Self::InPlace(_) | Self::LocalBuffered { .. } => {}
        }
    }
}

fn small_file(entry: &Entry) -> bool {
    entry.kind == EntryKind::File && entry.size.is_some_and(|size| size <= SMALL_FILE_LIMIT)
}

fn complete_file(entry: &Entry) -> bool {
    entry.kind == EntryKind::File
        && entry.size.is_some()
        && entry.mode.is_some()
        && entry.mtime.is_some()
}

fn visit_child(
    budget: &Mutex<PlanBudget>,
    parent_depth: usize,
    child: &Entry,
) -> Result<(), Error> {
    budget
        .lock()
        .unwrap()
        .visit(parent_depth + 1, true, file_size(child))
}

fn local_plan(
    root: PathBuf,
    cancel: &Cancel,
    budget: &Mutex<PlanBudget>,
) -> HashMap<PathBuf, PlanningNode> {
    let mut nodes = HashMap::new();
    let mut pending = vec![(root, 0, 0)];
    while let Some((path, depth, listed_bytes)) = pending.pop() {
        if cancel.check().is_err() || budget.lock().unwrap().failure.is_some() {
            break;
        }
        let node = (|| {
            budget.lock().unwrap().visit(depth, depth == 0, 0)?;
            let entry = local_source(&path)?;
            budget
                .lock()
                .unwrap()
                .resolve_size(depth, listed_bytes, file_size(&entry))?;
            let children = if entry.kind == EntryKind::Directory {
                let mut children = local::transfer_entries(&path, &cancel.flag, |child| {
                    visit_child(budget, depth, child)
                })?;
                children.sort_unstable_by(|a, b| a.name.cmp(&b.name));
                children
            } else {
                Vec::new()
            };
            pending.extend(
                children
                    .iter()
                    .rev()
                    .filter(|entry| !complete_file(entry))
                    .map(|entry| (path.join(&entry.name), depth + 1, file_size(entry))),
            );
            Ok((entry, children))
        })();
        nodes.insert(path, node);
    }
    nodes
}

fn local_source(path: &Path) -> Result<Entry, Error> {
    let info = std::fs::symlink_metadata(path)?;
    let mut entry = local_entry(path, &info);
    if info.is_symlink() {
        match std::fs::metadata(path) {
            Ok(target) if target.is_dir() => entry.symlink_target_kind = Some(EntryKind::Directory),
            Ok(target) => entry = local_entry(path, &target),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(entry)
}

async fn remote_source(sftp: &Sftp, path: &Path) -> Result<Entry, Error> {
    let info = sftp.fs().symlink_metadata(remote(path)).await?;

    let name = path.file_name().unwrap_or(path.as_os_str()).to_owned();
    let mut entry = sftp::entry(name.clone(), info);
    if entry.kind == EntryKind::Symlink {
        match sftp.fs().metadata(remote(path)).await {
            Ok(target) => {
                let target = sftp::entry(name, target);
                if target.kind == EntryKind::Directory {
                    entry.symlink_target_kind = Some(EntryKind::Directory);
                } else {
                    entry = target;
                }
            }
            Err(openssh_sftp_client::Error::SftpError(SftpErrorKind::NoSuchFile, _)) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(entry)
}

async fn finish_remote_part(
    sftp: &Sftp,
    part: &Path,
    target: &Path,
    metadata: Option<MetaData>,
    check_target: bool,
) -> Result<(), Error> {
    let (metadata, free) = tokio::join!(
        async {
            if let Some(metadata) = metadata {
                sftp.fs().set_metadata(remote(part), metadata).await?;
            }
            Ok::<_, Error>(())
        },
        async {
            if check_target {
                ensure_remote_free(sftp, target).await?;
            }
            Ok::<_, Error>(())
        }
    );
    metadata?;
    free
}

fn remote_metadata(
    mode: Option<u32>,
    mtime: Option<SystemTime>,
) -> Result<Option<MetaData>, Error> {
    if mode.is_none() && mtime.is_none() {
        return Ok(None);
    }
    let mut metadata = MetaDataBuilder::new();
    if let Some(mtime) = mtime {
        let time = UnixTimeStamp::new(mtime).map_err(io::Error::other)?;
        metadata.time(time, time);
    }
    if let Some(mode) = mode {
        metadata.permissions(((mode & 0o777) as u16).into());
    }
    Ok(Some(metadata.create()))
}

pub(crate) fn check_size(bytes: u64, limit: u64) -> Result<(), Error> {
    if bytes > limit {
        Err(Error::SizeLimit(bytes))
    } else {
        Ok(())
    }
}

struct LocalPartial(Option<PathBuf>);

impl Drop for LocalPartial {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn sanitized_download_mode(remote_mode: Option<u32>, staged: bool) -> Option<u32> {
    if staged {
        return Some(0o600);
    }
    remote_mode.map(|mode| (mode & 0o755 & !process_umask()) | 0o600)
}

/// Windows applies the folder's ACL instead of a umask.
#[cfg(windows)]
fn process_umask() -> u32 {
    0
}

#[cfg(unix)]
fn process_umask() -> u32 {
    static MASK: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *MASK.get_or_init(|| {
        #[cfg(target_os = "linux")]
        if let Ok(status) = std::fs::read_to_string("/proc/self/status")
            && let Some(mask) = status
                .lines()
                .find_map(|line| u32::from_str_radix(line.strip_prefix("Umask:")?.trim(), 8).ok())
        {
            return mask;
        }
        // Let the kernel apply umask to an empty file in a private directory
        // when /proc is unavailable. Calling umask(2) would affect other threads.
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        let probe = || -> io::Result<u32> {
            let dir = tempfile::tempdir()?;
            let file = std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o777)
                .open(dir.path().join("mode"))?;
            Ok(!file.metadata()?.mode() & 0o777)
        };
        probe().unwrap_or(0o077)
    })
}

fn local_entry(path: &Path, info: &std::fs::Metadata) -> Entry {
    let kind = if info.is_file() {
        EntryKind::File
    } else if info.is_dir() {
        EntryKind::Directory
    } else if info.is_symlink() {
        EntryKind::Symlink
    } else {
        EntryKind::Other
    };
    Entry {
        name: path.file_name().unwrap_or(path.as_os_str()).into(),
        kind,
        symlink_target_kind: None,
        size: Some(info.len()),
        mtime: info.modified().ok(),
        mode: crate::platform::mode(info).map(|mode| mode & 0o777),
        uid: None,
        gid: None,
        owner_name: None,
        group_name: None,
    }
}

pub(crate) async fn remote_existing(sftp: &Sftp, path: &Path) -> Result<Option<Entry>, Error> {
    match sftp.fs().symlink_metadata(remote(path)).await {
        Ok(info) => Ok(Some(sftp::entry(
            path.file_name().unwrap_or(path.as_os_str()).into(),
            info,
        ))),
        Err(openssh_sftp_client::Error::SftpError(SftpErrorKind::NoSuchFile, _)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(crate) async fn ensure_remote_free(sftp: &Sftp, target: &Path) -> Result<(), Error> {
    if remote_existing(sftp, target).await?.is_some() {
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "An item with that name already exists",
        )
        .into())
    } else {
        Ok(())
    }
}

pub(crate) async fn remove_remote_tree(sftp: &Sftp, path: PathBuf) -> Result<(), Error> {
    if path.file_name().is_none() || path.components().any(|part| part == Component::ParentDir) {
        return Err(
            io::Error::new(io::ErrorKind::InvalidInput, "Invalid path for deletion").into(),
        );
    }
    let normalized: PathBuf = path.components().collect();
    let mut pending = vec![(normalized, 0)];
    let budget = &Mutex::new(PlanBudget {
        entries: 1,
        ..PlanBudget::default()
    });
    let mut levels = BTreeMap::<_, Vec<_>>::new();
    let mut deletes = JoinSet::new();
    while !pending.is_empty() {
        let start = pending.len().saturating_sub(sftp::METADATA_CONCURRENCY);
        let walks = sftp::join_batch(pending.drain(start..).map(|(path, depth)| async move {
            // Recheck immediately before descending. Unlink itself does not follow links.
            let is_dir = sftp
                .fs()
                .symlink_metadata(remote(&path))
                .await?
                .file_type()
                .is_some_and(|kind| kind.is_dir());
            let children = if is_dir {
                Some(
                    sftp::read_dir_with(sftp, &path, |child| visit_child(budget, depth, child))
                        .await?,
                )
            } else {
                None
            };
            Ok::<_, Error>((path, depth, children))
        }))
        .await;
        for result in walks {
            let (path, depth, children) = result?;
            if let Some(children) = children {
                for entry in children {
                    let child = join_remote(&path, entry.name);
                    if matches!(entry.kind, EntryKind::Directory | EntryKind::Other) {
                        pending.push((child, depth + 1));
                    } else {
                        queue_unlink(sftp, &mut deletes, child).await?;
                    }
                }
                levels.entry(depth).or_default().push(path);
            } else {
                queue_unlink(sftp, &mut deletes, path).await?;
            }
        }
    }
    while let Some(result) = deletes.join_next().await {
        result.map_err(io::Error::other)??;
    }
    for (_, directories) in levels.into_iter().rev() {
        for batch in directories.chunks(sftp::METADATA_CONCURRENCY) {
            for result in sftp::join_batch(
                batch
                    .iter()
                    .map(|path| async move { sftp.fs().remove_dir(remote(path)).await }),
            )
            .await
            {
                result?;
            }
        }
    }
    Ok(())
}

async fn queue_unlink(
    sftp: &Sftp,
    deletes: &mut JoinSet<Result<(), openssh_sftp_client::Error>>,
    path: PathBuf,
) -> Result<(), Error> {
    if deletes.len() == sftp::METADATA_CONCURRENCY
        && let Some(result) = deletes.join_next().await
    {
        result.map_err(io::Error::other)??;
    }
    let mut fs = sftp.fs();
    deletes.spawn(async move { fs.remove_file(remote(&path)).await });
    Ok(())
}

/// The partial file beside `target`. Remote partials (`hidden`) are dotfiles
/// and stay POSIX paths on Windows.
fn partial_path(target: &Path, hidden: bool) -> PathBuf {
    let mut name = OsString::from(if hidden { "." } else { "" });
    name.push(target.file_name().expect("planned name"));
    name.push(".vela-part");
    if hidden {
        with_file_name_remote(target, name)
    } else {
        target.with_file_name(name)
    }
}

/// Preserve the last extension, treating a leading dot as part of the basename.
pub fn numbered_name(name: &OsStr, index: usize) -> OsString {
    let path = Path::new(name);
    let mut numbered = path.file_stem().unwrap_or(name).to_owned();
    numbered.push(format!(" ({index})"));
    if let Some(extension) = path.extension() {
        numbered.push(".");
        numbered.push(extension);
    }
    numbered
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_partial_paths_stay_posix() {
        assert_eq!(
            partial_path(Path::new("/home/user/a.txt"), true),
            Path::new("/home/user/.a.txt.vela-part")
        );
        assert_eq!(
            Endpoint::Local.join(Path::new("base"), "name"),
            Path::new("base").join("name")
        );
    }

    #[cfg(windows)]
    #[test]
    fn local_partial_paths_keep_native_separators() {
        assert_eq!(
            partial_path(Path::new(r"C:\tmp\a.txt"), false).to_str(),
            Some(r"C:\tmp\a.txt.vela-part")
        );
    }

    #[tokio::test]
    async fn buffered_publication_preserves_conflicts_metadata_and_cancellation() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("file");
        let (_, work) = planning_work(None);
        let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let prepared = || PreparedFile::LocalBuffered {
            bytes: b"content".to_vec(),
            mode: Some(0o600),
            mtime: Some(modified),
        };
        prepared()
            .publish(&target, &work.cancel, true)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"content");
        assert_eq!(
            std::fs::metadata(&target).unwrap().modified().unwrap(),
            modified
        );
        assert!(
            prepared()
                .publish(&target, &work.cancel, true)
                .await
                .is_err()
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"content");
        assert!(!partial_path(&target, false).exists());
        std::fs::remove_file(&target).unwrap();
        work.cancel.cancel();
        assert!(matches!(
            prepared().publish(&target, &work.cancel, true).await,
            Err(Error::Cancelled)
        ));
        assert!(!target.exists());
        assert!(!partial_path(&target, false).exists());
    }

    #[test]
    fn download_permissions_strip_special_and_shared_write_bits() {
        let expected = 0o600 | (0o155 & !process_umask());
        assert_eq!(sanitized_download_mode(Some(0o777), false), Some(expected));
        assert_eq!(sanitized_download_mode(Some(0o4755), false), Some(expected));
        assert_eq!(sanitized_download_mode(Some(0), false), Some(0o600));
        assert_eq!(sanitized_download_mode(Some(0o4777), true), Some(0o600));
        assert_eq!(sanitized_download_mode(None, true), Some(0o600));
    }

    #[test]
    fn local_plan_stops_at_the_entry_limit() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("file"), []).unwrap();
        let (_, work) = planning_work(None);
        let budget = Mutex::new(PlanBudget {
            entries: MAX_PLAN_ENTRIES - 1,
            ..PlanBudget::default()
        });
        let nodes = local_plan(dir.path().into(), &work.cancel, &budget);
        assert!(matches!(
            budget.lock().unwrap().failure,
            Some(PlanLimit::Entries)
        ));
        assert!(nodes[dir.path()].is_err());
    }

    fn planning_work(limit: Option<u64>) -> (Job, Work) {
        Work::new(
            Spec {
                direction: Direction::Download,
                sources: vec![PathBuf::from("/source")],
                destination: PathBuf::from("/destination"),
            },
            limit,
            None,
            Leftovers::default(),
        )
    }

    fn listing_entry(name: &str, mode: u32, size: u64) -> (u8, Vec<u8>) {
        let mut payload = 1_u32.to_be_bytes().to_vec(); // one name
        for field in [name, ""] {
            payload.extend((field.len() as u32).to_be_bytes());
            payload.extend(field.as_bytes());
        }
        payload.extend(5_u32.to_be_bytes()); // size and permissions
        payload.extend(size.to_be_bytes());
        payload.extend(mode.to_be_bytes());
        (104, payload)
    }

    #[tokio::test]
    async fn remote_plan_and_delete_refuse_an_overdeep_tree() {
        for delete in [false, true] {
            let mut listings = 0;
            let mut listed = false;
            let sftp = sftp::tests::server(move |kind, _| match kind {
                7 => {
                    let mut attrs = 4_u32.to_be_bytes().to_vec();
                    attrs.extend(0o040755_u32.to_be_bytes());
                    (105, attrs)
                }
                11 => {
                    listings += 1;
                    assert!(listings <= MAX_TREE_DEPTH + 1);
                    listed = false;
                    (102, vec![0, 0, 0, 1, 0])
                }
                12 if !listed => {
                    listed = true;
                    listing_entry("child", 0o040755, 0)
                }
                12 => (101, vec![0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0]), // EOF
                4 => (101, vec![0; 12]),
                _ => panic!("unexpected SFTP request {kind}"),
            })
            .await;
            if delete {
                let error = remove_remote_tree(&sftp, "/source".into())
                    .await
                    .unwrap_err();
                assert!(error.to_string().contains("maximum depth"));
            } else {
                let (job, work) = planning_work(None);
                work.run(&sftp).await;
                assert!(
                    std::iter::from_fn(|| job.events.try_recv().ok()).any(|event| {
                        matches!(event, Event::Item { result: ItemResult::Failed(reason), .. }
                        if reason.contains("maximum depth"))
                    })
                );
            }
            sftp.close().await.unwrap();
        }
    }

    #[tokio::test]
    async fn remote_staging_stops_reading_the_listing_at_the_byte_limit() {
        let mut reads = 0;
        let sftp = sftp::tests::server(move |kind, _| match kind {
            7 => {
                let mut attrs = 4_u32.to_be_bytes().to_vec();
                attrs.extend(0o040755_u32.to_be_bytes());
                (105, attrs)
            }
            11 => (102, vec![0, 0, 0, 1, 0]),
            12 => {
                reads += 1;
                assert_eq!(reads, 1, "read past the staging limit");
                listing_entry("large", 0o100644, 100)
            }
            4 => (101, vec![0; 12]),
            _ => panic!("unexpected SFTP request {kind}"),
        })
        .await;
        let (job, work) = planning_work(Some(99));
        work.run(&sftp).await;
        sftp.close().await.unwrap();
        assert!(
            std::iter::from_fn(|| job.events.try_recv().ok())
                .any(|event| matches!(event, Event::SizeLimit(100)))
        );
    }

    #[tokio::test]
    async fn case_insensitive_collision_uses_sequential_copy() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("README.md");
        std::fs::write(&target, "existing").unwrap();
        let entry = local_source(&target).unwrap();
        let (_, work) = Work::new(
            Spec {
                direction: Direction::Download,
                sources: Vec::new(),
                destination: directory.path().to_owned(),
            },
            None,
            None,
            Leftovers::default(),
        );
        for name in ["readme.md", "readme.md.VELA-PART"] {
            let rest = [(
                PathBuf::from(name),
                directory.path().join(name),
                local_source(&target).unwrap(),
            )];
            let (existing, prepared) = work
                .prepare_small_batch(
                    (Endpoint::Local, Endpoint::Local),
                    (Path::new("README.md"), &target, &entry, &target),
                    &rest,
                )
                .await;
            assert!(existing.is_none(), "batch probed colliding target {name}");
            assert!(prepared.is_empty());
        }
    }

    #[tokio::test]
    async fn cancellation_during_batch_checks_does_not_report_a_conflict() {
        let directory = tempfile::tempdir().unwrap();
        let sources: Vec<_> = ["first", "second"]
            .into_iter()
            .map(|name| {
                let path = directory.path().join(name);
                std::fs::write(&path, name).unwrap();
                path
            })
            .collect();
        let (job, work) = Work::new(
            Spec {
                direction: Direction::Upload,
                sources,
                destination: PathBuf::from("/destination"),
            },
            None,
            None,
            Leftovers::default(),
        );
        let cancel = job.cancel.clone();
        let sftp = sftp::tests::server(move |kind, _| {
            let mode: u32 = match kind {
                17 => 0o040755, // STAT destination folder
                7 => {
                    cancel.cancel(); // LSTAT during prepare_small_batch
                    0o100644
                }
                _ => panic!("unexpected SFTP request {kind}"),
            };
            let mut attrs = 4_u32.to_be_bytes().to_vec();
            attrs.extend(mode.to_be_bytes());
            (105, attrs) // ATTRS with permissions
        })
        .await;
        tokio::time::timeout(Duration::from_secs(5), work.run(&sftp))
            .await
            .unwrap();
        sftp.close().await.unwrap();

        let mut finished = false;
        while let Ok(event) = job.events.try_recv() {
            match event {
                Event::Conflict(_) | Event::Item { .. } | Event::Progress { .. } => {
                    panic!("unexpected event after mid-batch cancellation: {event:?}");
                }
                Event::Finished(summary) => {
                    assert_eq!(summary.status, Status::Cancelled);
                    assert_eq!((summary.copied, summary.skipped, summary.errors), (0, 0, 0));
                    finished = true;
                }
                _ => {}
            }
        }
        assert!(finished);
    }

    #[test]
    fn staging_size_guard_accepts_the_limit() {
        assert!(check_size(2_000_000_000, 2_000_000_000).is_ok());
        assert!(matches!(
            check_size(2_000_000_001, 2_000_000_000),
            Err(Error::SizeLimit(2_000_000_001))
        ));
    }

    #[test]
    fn numbers_names_without_losing_the_extension() {
        for (input, expected) in [
            ("nombre.txt", "nombre (2).txt"),
            ("archivo.tar.gz", "archivo.tar (2).gz"),
            ("README", "README (2)"),
            (".env", ".env (2)"),
            (".env.local", ".env (2).local"),
        ] {
            assert_eq!(numbered_name(OsStr::new(input), 2), expected);
        }
    }
}
