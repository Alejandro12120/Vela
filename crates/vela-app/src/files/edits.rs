//! Remote edits: a remote file opens as a local copy in the editor; saves
//! upload after a debounce, a changed remote file asks before it is
//! overwritten, and Activity lists every copy.

use std::{
    collections::{HashMap, HashSet},
    io,
    path::{Path, PathBuf},
    thread::JoinHandle,
    time::{Duration, Instant, SystemTime},
};

use rune::{Color, El, Transition, Tx, row, text};
use vela_core::{
    Session,
    edit::{
        self, DirectoryWatch, Edit, Index, IndexWriter, OpenRemote, Schedule, Snapshot, Stamp,
        State, Target, Upload,
    },
    text::visible,
};

use crate::{
    App,
    components::{
        button::{Variant, button, danger, small_icon_text_button},
        modal,
    },
    dev, dock,
    icons::{IconName, icon},
    theme::{Theme, type_},
    worker::{Inbox, block_on},
    workspace::{Connection, Dialog, Workspace},
};

pub const CANCEL: &str = "edit-dialog-cancel";
/// How long "Uploaded" stays in the dock.
const UPLOADED_TIME: Duration = Duration::from_secs(5);

/// Work coming back to the workspace from an edit's thread.
pub type EditJob = Box<dyn FnOnce(&mut Workspace, &mut Tx) + Send>;

#[derive(Default)]
pub struct Edits {
    index: Option<IndexWriter>,
    index_worker: Option<JoinHandle<Index>>,
    pub rows: Vec<Edit>,
    next_write: u64,
    applied_write: u64,
    pub removing: HashSet<Target>,
    watch: Option<DirectoryWatch>,
    activity: HashMap<Target, Activity>,
    /// Uploads asked for in Activity: their conflict opens its dialog whichever
    /// server is selected.
    asked: HashSet<Target>,
    pub error: Option<String>,
    pub inbox: Inbox<EditJob>,
}

#[derive(Default)]
struct Activity {
    schedule: Schedule,
    /// When the debounce ends and the copy is scanned.
    timer: Option<Instant>,
    notice: Option<(Instant, Notice)>,
    resume: bool,
}

enum Notice {
    Opening,
    Uploading,
    Pending,
    Uploaded(SystemTime),
    Error(String),
}

pub enum EditDialog {
    Large(Target, OpenRemote),
    Conflict(Target, Option<Stamp>),
    Discard(Target),
}

type IndexResult<T> = io::Result<(u64, io::Result<T>, Vec<Edit>)>;

impl Edits {
    pub fn new(inbox: Inbox<EditJob>) -> Self {
        Self {
            inbox,
            ..Default::default()
        }
    }

    pub fn has_active_session(&self, target: &Target) -> bool {
        self.activity
            .get(target)
            .is_some_and(|activity| activity.schedule.busy() || activity.timer.is_some())
    }

    #[cfg(test)]
    pub fn open_for_test(&mut self, server: &vela_core::config::Server) {
        let mut activity = Activity::default();
        activity.schedule.begin(Instant::now(), true);
        self.activity
            .insert(Target::new(server, "/notes.txt".into()), activity);
    }

    pub fn has_server(&self, id: &str) -> bool {
        self.rows.iter().any(|row| row.target.server_id == id)
            || self
                .activity
                .iter()
                .any(|(target, activity)| target.server_id == id && activity.schedule.busy())
    }

    /// How many edited files of server `id` have changes to upload.
    pub fn unuploaded(&self, id: &str) -> usize {
        self.rows
            .iter()
            .filter(|row| row.target.server_id == id && row.state != State::Synced)
            .count()
    }

    /// The edits that wait for the user: changes that nothing is uploading,
    /// conflicts and what failed.
    pub fn attention(&self) -> usize {
        let error = |target: &Target| {
            self.activity
                .get(target)
                .is_some_and(|activity| matches!(activity.notice, Some((_, Notice::Error(_)))))
        };
        let rows = self.rows.iter().filter(|row| {
            row.state == State::Conflict
                || error(&row.target)
                || (row.state == State::Pending && !self.has_active_session(&row.target))
        });
        // A file that couldn't be opened has no copy yet.
        let unopened = self
            .activity
            .keys()
            .filter(|target| error(target) && self.row(target).is_none());
        rows.count() + unopened.count()
    }

    fn row(&self, target: &Target) -> Option<&Edit> {
        self.rows.iter().find(|edit| &edit.target == target)
    }

    /// Runs `operation` on the index worker and hands its result, with the
    /// rows after it, to `then` on the UI thread.
    fn write<T, F>(
        &mut self,
        operation: F,
        then: impl FnOnce(&mut Workspace, IndexResult<T>, &mut Tx) + Send + 'static,
    ) -> bool
    where
        T: Send + 'static,
        F: FnOnce(&mut Index) -> io::Result<T> + Send + 'static,
    {
        let Some(index) = self.index.as_ref() else {
            return false;
        };
        self.next_write += 1;
        let revision = self.next_write;
        let pending =
            index.submit(move |index| (revision, operation(index), index.edits().to_vec()));
        self.inbox.spawn("edit-index", move || {
            let result = block_on(pending);
            Box::new(move |ws: &mut Workspace, tx: &mut Tx| then(ws, result, tx))
        });
        true
    }

    fn apply_write<T>(&mut self, result: IndexResult<T>) -> io::Result<T> {
        let (revision, result, rows) = result?;
        if revision > self.applied_write {
            self.applied_write = revision;
            self.rows = rows;
        }
        result
    }

    /// Stops the watcher and the index worker, then removes the synced copies.
    pub fn shutdown(&mut self) {
        self.watch.take();
        self.activity.clear();
        self.removing.clear();
        self.index.take();
        if let Some(worker) = self.index_worker.take()
            && let Ok(mut index) = worker.join()
            && let Err(error) = index.cleanup_synced()
        {
            eprintln!("Vela: couldn't clean the edit cache: {error}");
        }
    }
}

fn activity<'a>(ws: &'a mut Workspace, target: &Target) -> &'a mut Activity {
    ws.edits.activity.entry(target.clone()).or_default()
}

/// The file's name, for display.
fn name(target: &Target) -> String {
    let path = &target.remote_path;
    let name = path.file_name().unwrap_or(path.as_os_str());
    visible(&name.to_string_lossy()).into_owned()
}

fn remote(target: &Target) -> String {
    vela_core::path::remote_text(&target.remote_path).into_owned()
}

pub fn reveal(path: &Path) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        if std::process::Command::new("/usr/bin/open")
            .arg("-R")
            .arg(path)
            .status()?
            .success()
        {
            Ok(())
        } else {
            Err(io::Error::other("Couldn't show the copy in Finder"))
        }
    }
    #[cfg(windows)]
    {
        crate::dev::windows_shell::reveal(path)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let folder = path.parent().unwrap_or(path);
        if std::process::Command::new("xdg-open")
            .arg(folder)
            .status()?
            .success()
        {
            Ok(())
        } else {
            Err(io::Error::other("Couldn't show the folder"))
        }
    }
}

impl Workspace {
    /// Reads the edit index next to `servers.toml` and starts watching the
    /// copies, catching saves made while Vela was closed.
    pub fn load_edits(&mut self, dir: &Path, tx: &mut Tx) {
        if self.edits.index.is_some() {
            return;
        }
        let index = dev::edit_root().and_then(|root| Index::load(dir.to_owned(), root));
        match index {
            Ok(index) => {
                self.edits.rows = index.edits().to_vec();
                let (writer, worker) = index.into_worker();
                self.edits.index = Some(writer);
                self.edits.index_worker = Some(
                    std::thread::Builder::new()
                        .name("vela-edit-index".into())
                        .spawn(move || block_on(worker))
                        .expect("edit index thread"),
                );
            }
            Err(error) => {
                self.edits.error = Some(if error.kind() == io::ErrorKind::WouldBlock {
                    "Another Vela window has the edited files open".to_owned()
                } else {
                    format!("Couldn't read the edit index: {error}")
                });
                return;
            }
        }
        match DirectoryWatch::new() {
            Ok((watch, events)) => {
                self.edits.watch = Some(watch);
                self.edits.inbox.spawn_with("edit-watch", move |inbox| {
                    while let Ok(event) = block_on(events.recv()) {
                        inbox.push(Box::new(move |ws: &mut Workspace, tx: &mut Tx| {
                            let targets: Vec<Target> = match event {
                                Ok(event) => {
                                    dev::log(format_args!("edit watcher {event:?}"));
                                    ws.edits
                                        .rows
                                        .iter()
                                        .filter(|row| {
                                            DirectoryWatch::affects(&event, &row.local_path)
                                        })
                                        .map(|row| row.target.clone())
                                        .collect()
                                }
                                Err(error) => {
                                    ws.edits.error =
                                        Some(format!("Couldn't watch local copies: {error}"));
                                    ws.edits.rows.iter().map(|row| row.target.clone()).collect()
                                }
                            };
                            for target in targets {
                                ws.edit_changed(target, tx);
                            }
                        }));
                    }
                });
            }
            Err(error) => {
                self.edits.error = Some(format!("Couldn't start watching local copies: {error}"))
            }
        }
        for row in self.edits.rows.clone() {
            self.watch_edit(&row);
            self.edit_changed(row.target, tx);
        }
    }

    fn watch_edit(&mut self, row: &Edit) {
        if let Some(watch) = &mut self.edits.watch
            && let Err(error) = watch.add(&row.local_path)
        {
            self.edits.error = Some(format!("Couldn't watch {}: {error}", name(&row.target)));
        }
    }

    fn edit_session(&self, target: &Target) -> Option<Session> {
        if !self.servers.iter().any(|server| target.matches(server)) {
            return None;
        }
        match self.connections.get(&target.server_id) {
            Some(Connection::Connected { session, .. }) => Some(session.clone()),
            _ => None,
        }
    }

    /// A connection came up: sends its pending copies.
    pub fn edits_connected(&mut self, id: &str, tx: &mut Tx) {
        let Some(server) = self.servers.iter().find(|server| server.id == id).cloned() else {
            return;
        };
        let rows = self
            .edits
            .rows
            .iter()
            .filter(|row| row.target.matches(&server) && row.state != State::Synced)
            .map(|row| (row.target.clone(), row.state))
            .collect::<Vec<_>>();
        for (target, state) in rows {
            if state == State::Pending {
                self.request_upload(target, None, tx);
            }
        }
        if let Some(path) = dev::edit_path() {
            self.open_edit(id, path, tx);
        }
    }

    /// Opens `path` on `server` for editing: downloads it the first time,
    /// reopens the local copy after that.
    pub fn open_edit(&mut self, server: &str, path: PathBuf, tx: &mut Tx) {
        let Some(server) = self.servers.iter().find(|s| s.id == server) else {
            return;
        };
        self.open_edit_target(Target::new(server, path), tx);
    }

    fn open_edit_target(&mut self, target: Target, _tx: &mut Tx) {
        if self.edits.index.is_none() || self.edits.removing.contains(&target) {
            return;
        }
        let existing = self.edits.row(&target).cloned();
        let session = self.edit_session(&target);
        let entry = activity(self, &target);
        if entry.schedule.busy()
            || existing
                .as_ref()
                .is_some_and(|row| row.state != State::Synced)
            || session.is_none()
        {
            if let Some(row) = existing {
                self.launch_edit(row.target, row.local_path);
            }
            return;
        }
        entry.schedule.begin(Instant::now(), true);
        self.edit_notice(&target, Some(Notice::Opening));
        let session = session.unwrap();
        self.edits.inbox.spawn("edit-inspect", move || {
            let result = block_on(OpenRemote::inspect(&session, &target));
            Box::new(move |ws: &mut Workspace, tx: &mut Tx| {
                activity(ws, &target).schedule.finish();
                ws.edit_notice(&target, None);
                match result {
                    Ok(remote) if existing.is_none() && remote.stamp.size > edit::CONFIRM_SIZE => {
                        if ws.dialog.is_none() {
                            ws.open_dialog(
                                Dialog::Edit(EditDialog::Large(target.clone(), remote)),
                                tx,
                            );
                        } else {
                            ws.edit_error(
                                &target,
                                "Confirm the download once the current dialog closes",
                            );
                        }
                    }
                    Ok(remote) => ws.download_edit(target.clone(), remote),
                    Err(error) => {
                        ws.edit_error(&target, error);
                        if let Some(row) = existing {
                            ws.launch_edit(row.target, row.local_path);
                        }
                    }
                }
                ws.arm_edit_timer(target, tx);
            })
        });
    }

    fn download_edit(&mut self, target: Target, remote: OpenRemote) {
        let Some(session) = self.edit_session(&target) else {
            return;
        };
        let Some(index) = self.edits.index.as_ref() else {
            return;
        };
        let existing = self.edits.row(&target).cloned();
        let reopening = existing.is_some();
        let directory = (!reopening).then(|| {
            let target = target.clone();
            index.submit(move |index| index.directory(&target))
        });
        if !activity(self, &target).schedule.begin(Instant::now(), true) {
            return;
        }
        self.edit_notice(&target, Some(Notice::Opening));
        let key = target.clone();
        self.edits.inbox.spawn("edit-download", move || {
            let result = block_on(async move {
                if let Some(mut row) = existing {
                    let baseline = row.refresh(&session, remote).await?;
                    if let Some(baseline) = baseline {
                        row.baseline = baseline;
                    }
                    Ok::<_, vela_core::Error>((row, None))
                } else {
                    let directory = directory.unwrap().await??;
                    let row = remote.open(&session, key, directory.path()).await?;
                    Ok((row, Some(directory)))
                }
            });
            Box::new(move |ws: &mut Workspace, tx: &mut Tx| match result {
                Ok((row, directory)) => {
                    let saved_row = row.clone();
                    let wrote = ws.save_edit(row, directory, move |ws, saved, tx| {
                        activity(ws, &target).schedule.finish();
                        ws.edit_notice(&target, None);
                        if ws.finish_edit_save(&target, Some(saved)) {
                            if !reopening {
                                ws.watch_edit(&saved_row);
                            }
                            ws.launch_edit(target.clone(), saved_row.local_path.clone());
                        }
                        if reopening {
                            ws.edit_changed(target, tx);
                        }
                    });
                    if !wrote {
                        tx.wake_after(Duration::ZERO);
                    }
                }
                Err(error) => {
                    activity(ws, &target).schedule.finish();
                    ws.edit_notice(&target, None);
                    ws.edit_error(&target, error);
                    if let Some(row) = ws.edits.row(&target) {
                        ws.launch_edit(target.clone(), row.local_path.clone());
                    }
                    if reopening {
                        ws.edit_changed(target, tx);
                    }
                }
            })
        });
    }

    fn save_edit(
        &mut self,
        row: Edit,
        directory: Option<tempfile::TempDir>,
        then: impl FnOnce(&mut Workspace, IndexResult<()>, &mut Tx) + Send + 'static,
    ) -> bool {
        self.edits.write(
            move |index| {
                index.put(row)?;
                if let Some(directory) = directory {
                    let _ = directory.keep();
                }
                Ok(())
            },
            then,
        )
    }

    fn finish_edit_save(&mut self, target: &Target, saved: Option<IndexResult<()>>) -> bool {
        match saved.map(|result| self.edits.apply_write(result)) {
            Some(Ok(())) => true,
            Some(Err(error)) => {
                self.edit_error(target, format!("Couldn't save edits.toml: {error}"));
                false
            }
            None => false,
        }
    }

    fn launch_edit(&self, target: Target, path: PathBuf) {
        dev::log(format_args!(
            "edit opened {} -> {}",
            remote(&target),
            path.display()
        ));
        let editor = self.settings.editor.clone();
        self.edits.inbox.spawn("edit-launch", move || {
            let result = dev::open_file(&path, editor.as_deref());
            Box::new(move |ws: &mut Workspace, _: &mut Tx| {
                if let Err(error) = result {
                    ws.edit_error(&target, error);
                }
            })
        });
    }

    fn edit_changed(&mut self, target: Target, tx: &mut Tx) {
        activity(self, &target).schedule.changed(Instant::now());
        dev::log(format_args!("edit debounce {}", remote(&target)));
        self.arm_edit_timer(target, tx);
    }

    fn arm_edit_timer(&mut self, target: Target, tx: &mut Tx) {
        if self.edits.removing.contains(&target) {
            return;
        }
        let Some(delay) = activity(self, &target).schedule.delay(Instant::now()) else {
            return;
        };
        activity(self, &target).timer = Some(Instant::now() + delay);
        tx.wake_after(delay);
    }

    /// Applies finished edit work and scans copies whose debounce ended.
    pub fn poll_edits(&mut self, tx: &mut Tx) -> bool {
        let jobs = self.edits.inbox.take();
        let mut changed = !jobs.is_empty();
        for job in jobs {
            job(self, tx);
        }
        let now = Instant::now();
        let due: Vec<Target> = self
            .edits
            .activity
            .iter_mut()
            .filter_map(|(target, activity)| match activity.timer {
                Some(at) if at <= now => {
                    activity.timer = None;
                    Some(target.clone())
                }
                Some(at) => {
                    tx.wake_after(at - now);
                    None
                }
                None => None,
            })
            .collect();
        for target in due {
            changed = true;
            self.scan_edit(target, false, None, tx);
        }
        for activity in self.edits.activity.values_mut() {
            if let Some((shown, Notice::Uploaded(_))) = &activity.notice {
                match UPLOADED_TIME.checked_sub(shown.elapsed()) {
                    Some(left) if !left.is_zero() => tx.wake_after(left),
                    _ => {
                        activity.notice = None;
                        changed = true;
                    }
                }
            }
        }
        changed
    }

    fn request_upload(&mut self, target: Target, expected: Option<Stamp>, tx: &mut Tx) {
        self.scan_edit(target, true, expected, tx);
    }

    fn scan_edit(&mut self, target: Target, immediate: bool, expected: Option<Stamp>, tx: &mut Tx) {
        if self.edits.removing.contains(&target) {
            return;
        }
        let Some(row) = self.edits.row(&target).cloned() else {
            return;
        };
        let activity = activity(self, &target);
        if !activity.schedule.begin(Instant::now(), immediate) {
            activity.resume |= immediate && expected.is_none();
            return;
        }
        activity.timer.take();
        let _ = tx;
        self.edits.inbox.spawn("edit-scan", move || {
            let result = row.snapshot();
            let mut row = row;
            Box::new(move |ws: &mut Workspace, tx: &mut Tx| {
                match result {
                    Ok(Some(snapshot)) => {
                        if ws.send_edit(row, snapshot, immediate, expected, tx) {
                            return;
                        }
                    }
                    Ok(None) => {
                        dev::log(format_args!("edit unchanged {}", remote(&target)));
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        ws.edit_changed(target.clone(), tx);
                    }
                    Err(error) => {
                        if row.state == State::Synced {
                            row.state = State::Pending;
                            let key = target.clone();
                            if ws.save_edit(row, None, move |ws, saved, tx| {
                                ws.finish_edit_save(&key, Some(saved));
                                ws.edit_error(&key, error);
                                ws.finish_edit_job(key, tx);
                            }) {
                                return;
                            }
                            ws.finish_edit_job(target, tx);
                            return;
                        }
                        ws.edit_error(&target, error);
                    }
                }
                ws.finish_edit_job(target, tx);
            })
        });
    }

    fn send_edit(
        &mut self,
        mut row: Edit,
        snapshot: Snapshot,
        immediate: bool,
        expected: Option<Stamp>,
        tx: &mut Tx,
    ) -> bool {
        if row.state == State::Conflict && !immediate {
            return false;
        }
        let target = row.target.clone();
        if row.state == State::Synced {
            row.state = State::Pending;
            let pending = row.clone();
            return self.save_edit(pending, None, move |ws, saved, tx| {
                if ws.finish_edit_save(&target, Some(saved)) {
                    ws.upload_edit(row, snapshot, expected, tx);
                } else {
                    ws.finish_edit_job(target, tx);
                }
            });
        }
        self.upload_edit(row, snapshot, expected, tx);
        true
    }

    fn upload_edit(
        &mut self,
        mut row: Edit,
        snapshot: Snapshot,
        expected: Option<Stamp>,
        tx: &mut Tx,
    ) {
        let target = row.target.clone();
        let Some(session) = self.edit_session(&target) else {
            dev::log(format_args!("edit pending offline {}", remote(&target)));
            self.edit_notice(&target, Some(Notice::Pending));
            self.finish_edit_job(target, tx);
            return;
        };
        self.edit_notice(&target, Some(Notice::Uploading));
        dev::log(format_args!("edit upload start {}", remote(&target)));
        self.edits.inbox.spawn("edit-upload", move || {
            let result =
                block_on(row.upload(&session, snapshot, expected.unwrap_or(row.baseline.remote)));
            Box::new(move |ws: &mut Workspace, tx: &mut Tx| {
                let conflict = match result {
                    Ok(Upload::Synced(baseline)) => {
                        dev::log(format_args!(
                            "edit uploaded {} sha256={}",
                            remote(&target),
                            baseline.sha256
                        ));
                        if let Some(folder) = target.remote_path.parent() {
                            // Its size and date are new.
                            let folders = [folder.to_owned()];
                            ws.refresh_folders(Some(&target.server_id), &folders);
                        }
                        row.baseline = baseline;
                        row.state = State::Synced;
                        None
                    }
                    Ok(Upload::Conflict(stamp)) => {
                        dev::log(format_args!("edit conflict {}", remote(&target)));
                        row.state = State::Conflict;
                        Some(stamp)
                    }
                    Err(error) => {
                        ws.edit_error(&target, error);
                        ws.finish_edit_job(target, tx);
                        return;
                    }
                };
                let key = target.clone();
                let wrote = ws.save_edit(row, None, move |ws, saved, tx| {
                    if ws.finish_edit_save(&key, Some(saved)) {
                        if let Some(stamp) = conflict {
                            ws.edit_notice(&key, None);
                            let asked = ws.edits.asked.contains(&key);
                            if ws.dialog.is_none()
                                && ws.palette.is_none()
                                && (asked || ws.selected.as_deref() == Some(&key.server_id))
                            {
                                ws.open_dialog(
                                    Dialog::Edit(EditDialog::Conflict(key.clone(), stamp)),
                                    tx,
                                );
                            }
                        } else {
                            ws.edit_notice(&key, Some(Notice::Uploaded(SystemTime::now())));
                        }
                    }
                    ws.finish_edit_job(key, tx);
                });
                if !wrote {
                    ws.finish_edit_job(target, tx);
                }
            })
        });
    }

    fn finish_edit_job(&mut self, target: Target, tx: &mut Tx) {
        self.edits.asked.remove(&target);
        let activity = activity(self, &target);
        activity.schedule.finish();
        if std::mem::take(&mut activity.resume) {
            self.request_upload(target, None, tx);
        } else {
            self.arm_edit_timer(target, tx);
        }
    }

    fn edit_notice(&mut self, target: &Target, notice: Option<Notice>) {
        activity(self, target).notice = notice.map(|notice| (Instant::now(), notice));
    }

    fn edit_error(&mut self, target: &Target, error: impl std::fmt::Display) {
        dev::log(format_args!("edit error {}: {error}", remote(target)));
        self.edit_notice(target, Some(Notice::Error(error.to_string())));
    }

    fn later_copy(&mut self, target: Target, tx: &mut Tx) {
        let Some(row) = self.edits.row(&target).cloned() else {
            return;
        };
        let Some(session) = self.edit_session(&target) else {
            return;
        };
        if !activity(self, &target).schedule.begin(Instant::now(), true) {
            return;
        }
        let _ = tx;
        self.edits.inbox.spawn("edit-copy", move || {
            let result = match block_on(row.save_remote_copy(&session)) {
                Ok(path) => reveal(&path),
                Err(error) => Err(io::Error::other(error)),
            };
            Box::new(move |ws: &mut Workspace, tx: &mut Tx| {
                if let Err(error) = result {
                    ws.edit_error(&target, error);
                }
                ws.finish_edit_job(target, tx);
            })
        });
    }

    fn remove_edit(&mut self, target: Target, discard: bool) {
        let Some(row) = self.edits.row(&target).cloned() else {
            return;
        };
        if self.edits.index.is_none()
            || self.edits.removing.contains(&target)
            || !activity(self, &target).schedule.begin(Instant::now(), true)
        {
            return;
        }
        self.edits.removing.insert(target.clone());
        let key = target.clone();
        self.edits.write(
            move |index| index.remove(&key, discard),
            move |ws, result, tx| {
                ws.edits.removing.remove(&target);
                match ws.edits.apply_write(result) {
                    Ok(true) => ws.edit_removed(&row),
                    Ok(false) => {
                        activity(ws, &target).schedule.finish();
                        ws.edit_changed(target, tx);
                    }
                    Err(error) => {
                        activity(ws, &target).schedule.finish();
                        ws.edit_error(&target, error);
                        ws.arm_edit_timer(target, tx);
                    }
                }
            },
        );
    }

    fn edit_removed(&mut self, row: &Edit) {
        self.edits.activity.remove(&row.target);
        if let Some(watcher) = &mut self.edits.watch {
            let _ = watcher.remove(&row.local_path);
        }
    }

    /// "Clear edit copies?" confirmed: removes the synced copies that no
    /// editor session holds.
    pub fn empty_edit_copies(&mut self, tx: &mut Tx) {
        self.finish_dialog(tx);
        let rows: Vec<_> = self
            .edits
            .rows
            .iter()
            .filter(|edit| {
                edit.state == State::Synced
                    && !self.edits.has_active_session(&edit.target)
                    && !self.edits.removing.contains(&edit.target)
            })
            .cloned()
            .collect();
        let targets: HashSet<Target> = rows.iter().map(|row| row.target.clone()).collect();
        let removing = targets.clone();
        if self.edits.write(
            move |index| index.clear_synced(&targets),
            move |ws, result, tx| {
                let _ = ws.edits.apply_write(result);
                ws.scan_edit_copies();
                for row in rows {
                    ws.edits.removing.remove(&row.target);
                    if ws.edits.row(&row.target).is_some() {
                        ws.arm_edit_timer(row.target, tx);
                    } else {
                        ws.edit_removed(&row);
                    }
                }
            },
        ) {
            self.edits.removing.extend(removing);
        }
    }

    /// The edit dialog's main button.
    pub fn confirm_edit(&mut self, tx: &mut Tx) {
        let Some(Dialog::Edit(dialog)) = self.dialog.take() else {
            return;
        };
        self.finish_dialog(tx);
        match dialog {
            EditDialog::Large(target, remote) => self.download_edit(target, remote),
            EditDialog::Discard(target) => self.remove_edit(target, true),
            EditDialog::Conflict(target, Some(stamp)) => {
                self.request_upload(target, Some(stamp), tx)
            }
            EditDialog::Conflict(_, None) => {}
        }
    }

    /// Upload Now and the Retry of an edit: sends the copy's changes, or opens
    /// the file again.
    fn retry_edit(&mut self, target: Target, tx: &mut Tx) {
        let pending = self
            .edits
            .row(&target)
            .is_some_and(|row| row.state != State::Synced);
        if pending {
            self.edits.asked.insert(target.clone());
            self.request_upload(target, None, tx);
        } else {
            self.open_edit_target(target, tx);
        }
    }

    fn dismiss_edit_error(&mut self, target: &Target) {
        if self.edits.row(target).is_some() {
            self.edit_notice(target, None);
        } else {
            self.edits.activity.remove(target);
        }
    }

    fn reveal_edit(&mut self, target: Target) {
        let Some(row) = self.edits.row(&target) else {
            return;
        };
        let path = row.local_path.clone();
        self.edits.inbox.spawn("edit-reveal", move || {
            let result = reveal(&path);
            Box::new(move |ws: &mut Workspace, _: &mut Tx| {
                if let Err(error) = result {
                    ws.edit_error(&target, error);
                }
            })
        });
    }
}

/// The edit dialogs: the download confirmation, discarding changes and the
/// remote conflict.
pub fn dialog(dialog: &EditDialog, t: &Theme) -> El {
    let (title, body, confirm, cancel) = match dialog {
        EditDialog::Large(_, remote) => (
            "Download to Edit".to_owned(),
            format!(
                "This file is {}. Download it to edit?",
                super::metadata::format_size(remote.stamp.size)
            ),
            Some("Download"),
            "Cancel",
        ),
        EditDialog::Discard(target) => (
            "Discard Changes".to_owned(),
            format!(
                "Delete the local copy of “{}” and discard its changes?",
                name(target)
            ),
            Some("Discard Changes"),
            "Cancel",
        ),
        EditDialog::Conflict(target, stamp) => (
            "The remote file changed since you opened it".to_owned(),
            visible(&remote(target)).into_owned(),
            stamp.as_ref().map(|_| "Overwrite Remote File"),
            "Later",
        ),
    };
    let conflict = matches!(dialog, EditDialog::Conflict(..));
    let small = |el: El| if conflict { el.font(type_::META) } else { el };
    let mut footer = row().flex_wrap().justify_end().gap(4.).child(small(
        button(CANCEL, cancel, Variant::Secondary, t)
            .on_press(|s: &mut App, tx: &mut Tx| s.ws.finish_dialog(tx)),
    ));
    if let EditDialog::Conflict(target, _) = dialog {
        let target = target.clone();
        footer = footer.child(
            button(
                "edit-save-copy",
                "Save Remote File as a Copy",
                Variant::Secondary,
                t,
            )
            .font(type_::META)
            .on_press(move |s: &mut App, tx: &mut Tx| {
                s.ws.finish_dialog(tx);
                s.ws.later_copy(target.clone(), tx);
            }),
        );
    }
    if let Some(label) = confirm {
        let confirm = match dialog {
            EditDialog::Large(..) => button(crate::dialogs::CONFIRM, label, Variant::Primary, t),
            EditDialog::Discard(_) => danger(crate::dialogs::CONFIRM, label, t),
            EditDialog::Conflict(..) => {
                button(crate::dialogs::CONFIRM, label, Variant::Secondary, t)
            }
        };
        let mut confirm = confirm.on_press(|s: &mut App, tx: &mut Tx| s.ws.confirm_edit(tx));
        if conflict {
            confirm = confirm.font(type_::META).color(t.danger);
        }
        footer = footer.child(confirm);
    }
    let lead = match dialog {
        EditDialog::Large(..) => None,
        EditDialog::Discard(_) => Some((IconName::Undo, t.danger)),
        EditDialog::Conflict(..) => Some((IconName::Warning, t.warning)),
    };
    modal::overlay(
        "dialog/edit",
        &title,
        lead,
        text(body).font(type_::BODY).color(t.text).wrap(),
        footer,
        t,
        false,
        |s: &mut App, tx: &mut Tx| s.ws.finish_dialog(tx),
    )
}

fn server_name(ws: &Workspace, target: &Target) -> String {
    ws.servers
        .iter()
        .find(|server| server.id == target.server_id)
        .map_or_else(
            || "Removed server".to_owned(),
            |server| server.display_name().to_owned(),
        )
}

/// The edits in Activity: every copy with its server, state and actions, those
/// with something to upload first.
pub fn rows(ws: &Workspace, t: &Theme) -> Vec<El> {
    let mut rows: Vec<&Edit> = ws.edits.rows.iter().collect();
    rows.sort_by_key(|row| row.state == State::Synced);
    let mut unopened: Vec<_> = ws
        .edits
        .activity
        .iter()
        .filter(|(target, _)| ws.edits.row(target).is_none())
        .filter_map(|(target, activity)| match &activity.notice {
            Some((when, Notice::Error(error))) => Some((when, target, error)),
            _ => None,
        })
        .collect();
    unopened.sort_by_key(|(when, ..)| **when);
    let failed = ws.edits.error.iter().map(|error| {
        dock::activity_row(
            "edit-error",
            icon(IconName::Error).color(t.danger),
            "Edits",
            "",
            t,
        )
        .child(dock::activity_line("line", error, t.danger))
    });
    failed
        .chain(
            unopened
                .into_iter()
                .map(|(_, target, error)| unopened_row(ws, target, error, t)),
        )
        .chain(rows.into_iter().map(|edit| edit_row(ws, edit, t)))
        .collect()
}

fn key(part: &str, target: &Target) -> String {
    format!("{part}/{}{}", target.server_id, remote(target))
}

/// A file that couldn't be opened for editing.
fn unopened_row(ws: &Workspace, target: &Target, error: &str, t: &Theme) -> El {
    let (retry, dismiss) = (target.clone(), target.clone());
    let actions = dock::row_actions()
        .children(ws.edit_session(target).map(|_| {
            small_icon_text_button(
                key("edit-retry", target),
                IconName::RotateCcw,
                "Retry",
                Variant::Secondary,
                t,
            )
            .on_press(move |s: &mut App, tx: &mut Tx| s.ws.retry_edit(retry.clone(), tx))
        }))
        .child(
            dock::row_button(
                key("edit-dismiss", target),
                "Dismiss",
                IconName::Close,
                None,
                t,
            )
            .on_press(move |s: &mut App| s.ws.dismiss_edit_error(&dismiss)),
        );
    dock::activity_row_with(
        key("edit-row", target),
        icon(IconName::Edits).color(t.secondary_text),
        &name(target),
        &server_name(ws, target),
        actions,
        t,
    )
    .child(dock::activity_line("line", error, t.danger))
}

fn edit_row(ws: &Workspace, edit: &Edit, t: &Theme) -> El {
    let target = &edit.target;
    let activity = ws.edits.activity.get(target);
    let busy = activity.is_some_and(|activity| activity.schedule.busy());
    let notice = activity.and_then(|activity| activity.notice.as_ref());
    let (state, color) = match (edit.state, notice) {
        (_, Some((_, Notice::Error(error)))) => (error.clone(), t.danger),
        (_, Some((_, Notice::Uploading))) => ("Uploading changes…".to_owned(), t.secondary_text),
        (_, Some((_, Notice::Opening))) => ("Opening…".to_owned(), t.secondary_text),
        (State::Synced, _) => ("Synced".to_owned(), t.success),
        (State::Pending, _) => ("Unuploaded Changes".to_owned(), t.warning),
        (State::Conflict, _) => ("Conflict".to_owned(), t.danger),
    };
    let action = |part: &str,
                  glyph: IconName,
                  label: &str,
                  tone: Option<Color>,
                  run: fn(&mut Workspace, Target, &mut Tx)| {
        let target = target.clone();
        dock::row_button(key(part, &target), label, glyph, tone, t)
            .on_press(move |s: &mut App, tx: &mut Tx| run(&mut s.ws, target.clone(), tx))
    };
    let mut actions = dock::row_actions();
    if !busy && ws.edit_session(target).is_some() {
        let upload = target.clone();
        actions = actions.child(
            small_icon_text_button(
                key("edit-upload", target),
                IconName::Upload,
                if edit.state == State::Conflict {
                    "Resolve…"
                } else {
                    "Upload Now"
                },
                Variant::Secondary,
                t,
            )
            .on_press(move |s: &mut App, tx: &mut Tx| {
                s.ws.edits.asked.insert(upload.clone());
                s.ws.request_upload(upload.clone(), None, tx);
            }),
        );
    }
    actions = actions
        .child(action(
            "edit-open",
            IconName::ExternalLink,
            "Open",
            None,
            |ws, target, tx| ws.open_edit_target(target, tx),
        ))
        .child(action(
            "edit-reveal",
            IconName::FolderOpen,
            if cfg!(target_os = "macos") {
                "Show in Finder"
            } else {
                "Show in Folder"
            },
            None,
            |ws, target, _| ws.reveal_edit(target),
        ));
    if !busy {
        actions = actions.child(if edit.state == State::Synced {
            action(
                "edit-stop",
                IconName::Close,
                "Stop Editing",
                None,
                |ws, target, _| ws.remove_edit(target, false),
            )
        } else {
            action(
                "edit-discard",
                IconName::Undo,
                "Discard Changes…",
                Some(t.danger),
                |ws, target, tx| ws.open_dialog(Dialog::Edit(EditDialog::Discard(target)), tx),
            )
        });
    }
    let path = visible(&remote(target)).into_owned();
    dock::activity_row_with(
        key("edit-row", target),
        icon(IconName::Edits).color(t.secondary_text),
        &name(target),
        &server_name(ws, target),
        actions,
        t,
    )
    .child(
        row()
            .key("line")
            .child_exit(Transition::none())
            .gap(8.)
            .min_w(0.)
            .help(path.clone())
            .child(
                text(state)
                    .key("state")
                    .font(type_::META)
                    .color(color)
                    .shrink()
                    .min_w(0.)
                    .truncate(),
            )
            .child(
                text(path)
                    .key("path")
                    .font(type_::META)
                    .color(t.secondary_text)
                    .shrink()
                    .min_w(0.)
                    .truncate(),
            ),
    )
}

/// The latest thing an edit has to say for which `wanted` holds.
fn latest(ws: &Workspace, wanted: impl Fn(&Notice) -> bool) -> Option<(&Target, &Notice)> {
    ws.edits
        .activity
        .iter()
        .filter_map(|(target, row)| {
            let (when, notice) = row.notice.as_ref()?;
            wanted(notice).then_some((target, notice, when))
        })
        .max_by_key(|(_, notice, when)| (matches!(notice, Notice::Uploading), **when))
        .map(|(target, notice, _)| (target, notice))
}

/// What failed, for the dock's strip.
pub fn failure(ws: &Workspace, t: &Theme) -> Option<dock::Note> {
    if let Some((target, Notice::Error(error))) =
        latest(ws, |notice| matches!(notice, Notice::Error(_)))
    {
        let (retry, dismiss) = (target.clone(), target.clone());
        let mut note = dock::Note::new(IconName::Error, t.danger, name(target), error.clone());
        note.route = Some(server_name(ws, target));
        note.tone = Some(t.danger);
        if ws.edit_session(target).is_some() {
            note = note.action(
                small_icon_text_button(
                    "edit-retry",
                    IconName::RotateCcw,
                    "Retry",
                    Variant::Secondary,
                    t,
                )
                .on_press(move |s: &mut App, tx: &mut Tx| s.ws.retry_edit(retry.clone(), tx)),
            );
        }
        return Some(
            note.action(
                dock::row_button("edit-dismiss", "Dismiss", IconName::Close, None, t)
                    .on_press(move |s: &mut App| s.ws.dismiss_edit_error(&dismiss)),
            ),
        );
    }
    let error = ws.edits.error.as_ref()?;
    let mut note = dock::Note::new(IconName::Error, t.danger, String::new(), error.clone());
    note.tone = Some(t.danger);
    Some(note)
}

/// What an edit is doing, or what was just uploaded, for the dock's strip.
pub fn progress(ws: &Workspace, t: &Theme) -> Option<dock::Note> {
    let (target, notice) = latest(ws, |notice| {
        !matches!(notice, Notice::Error(_) | Notice::Pending)
    })?;
    let (glyph, color, caption) = match notice {
        Notice::Opening => (IconName::Spinner, t.secondary_text, "Opening…".to_owned()),
        Notice::Uploading => (
            IconName::Upload,
            t.secondary_text,
            "Uploading changes…".to_owned(),
        ),
        Notice::Uploaded(time) => (
            IconName::Check,
            t.success,
            format!("Uploaded · {}", super::metadata::clock(*time)),
        ),
        Notice::Pending | Notice::Error(_) => return None,
    };
    let mut note = dock::Note::new(glyph, color, name(target), caption);
    note.route = Some(server_name(ws, target));
    Some(note)
}

/// Changes that nothing is uploading, for the dock's strip.
pub fn unuploaded(ws: &Workspace, t: &Theme) -> Option<dock::Note> {
    let waiting: Vec<_> = ws
        .edits
        .rows
        .iter()
        .filter(|row| {
            row.state == State::Conflict
                || (row.state == State::Pending && !ws.edits.has_active_session(&row.target))
        })
        .collect();
    let (name, caption) = match waiting.as_slice() {
        [] => return None,
        [edit] => (name(&edit.target), "Unuploaded changes".to_owned()),
        edits => (
            String::new(),
            format!("{} files with unuploaded changes", edits.len()),
        ),
    };
    let mut note = dock::Note::new(IconName::Warning, t.warning, name, caption);
    note.tone = Some(t.warning);
    Some(
        note.action(
            button("edit-review", "Review", Variant::Secondary, t)
                .h(24.)
                .font(type_::META)
                .on_press(|s: &mut App, tx: &mut Tx| s.ws.show_activity(tx)),
        ),
    )
}
