//! Remote edits: a remote file opens as a local copy in the editor; saves
//! upload after a debounce, a changed remote file asks before it is
//! overwritten, and the Edits popover lists every copy.

use std::{
    collections::{HashMap, HashSet},
    io,
    path::{Path, PathBuf},
    thread::JoinHandle,
    time::{Duration, Instant, SystemTime},
};

use rune::{Align, El, Side, Transition, Tx, col, row, text};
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
        button::{Variant, button, danger, icon_text_button},
        modal, motion,
    },
    dev,
    icons::{IconName, sized},
    theme::{Theme, type_},
    worker::{Inbox, block_on},
    workspace::{Connection, Dialog, Workspace},
};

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
    banner: HashSet<String>,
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
                self.edits.error = Some(format!("Couldn't read the edit index: {error}"));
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

    /// A connection came up: offer to review its unuploaded copies and send
    /// the pending ones.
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
        if !rows.is_empty() {
            self.edits.banner.insert(server.id.clone());
            for (target, state) in rows {
                if state == State::Pending {
                    self.request_upload(target, None, tx);
                }
            }
        }
        if dev::edit_view().as_deref() == Some("popover") {
            self.edits_popover = true;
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
            Some(Ok(())) => {
                self.clear_resolved_banner(&target.server_id);
                true
            }
            Some(Err(error)) => {
                self.edit_error(target, format!("Couldn't save edits.toml: {error}"));
                false
            }
            None => false,
        }
    }

    fn clear_resolved_banner(&mut self, id: &str) {
        if self.edits.banner.contains(id)
            && !self
                .edits
                .rows
                .iter()
                .any(|row| row.target.server_id == id && row.state != State::Synced)
        {
            self.edits.banner.remove(id);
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
        // "Uploaded" fades back to the plain caption.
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
                            if ws.dialog.is_none() && ws.selected.as_deref() == Some(&key.server_id)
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
        self.clear_resolved_banner(&row.target.server_id);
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

    pub fn edit_header_count(&self, id: &str) -> usize {
        self.edits
            .rows
            .iter()
            .filter(|row| row.target.server_id == id)
            .count()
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

pub fn show_edit_count(count: usize) -> bool {
    count > 0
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
        button("edit-dialog-cancel", cancel, Variant::Secondary, t)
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

/// The count chip beside the Edits label.
pub fn header_count(count: usize, t: &Theme) -> Option<El> {
    show_edit_count(count).then(|| {
        text(count.to_string())
            .key("edits-count")
            .font(type_::META)
            .color(t.secondary_text)
            .px(4.)
            .radius(4.)
            .fill(t.hover)
    })
}

/// The Edits popover: every copy of the selected server with its state and
/// actions, under the header's Edits button.
pub fn popover(ws: &Workspace, t: &Theme) -> Option<El> {
    if !ws.edits_popover || ws.dialog.is_some() {
        return None;
    }
    let id = ws.selected.as_ref()?;
    let rows: Vec<_> = ws
        .edits
        .rows
        .iter()
        .filter(|row| &row.target.server_id == id)
        .collect();
    let mut list = col()
        .key("edit-list")
        .child_exit(Transition::none())
        .max_h(360.)
        .scroll(rune::ScrollSpec::default());
    if rows.is_empty() {
        list = list.child(
            text("No files being edited")
                .key("edit-none")
                .font(type_::BODY)
                .color(t.secondary_text)
                .padding(12.),
        );
    }
    for (i, row) in rows.into_iter().enumerate() {
        list = list.child(edit_row(ws, row, i, t));
    }
    Some(motion::pop(
        col()
            .key("edit-popover")
            .anchored("edits", Side::Bottom, Align::End, 4.)
            .modal_tx(true, |s: &mut App, _: &mut Tx| s.ws.edits_popover = false)
            .w(380.)
            .radius(8.)
            .fill(t.raised)
            .border(1., t.border)
            .shadow(4., 16., t.overlay)
            .child(
                text("Edits")
                    .font(type_::BODY_MEDIUM)
                    .color(t.text)
                    .px(12.)
                    .py(8.),
            )
            .child(list),
        -4.,
        t.still,
    ))
}

fn edit_row(ws: &Workspace, edit: &Edit, i: usize, t: &Theme) -> El {
    let target = &edit.target;
    let (state, color, glyph) = match edit.state {
        State::Synced => ("Synced", t.success, Some(IconName::Check)),
        State::Pending => ("Unuploaded Changes", t.warning, None),
        State::Conflict => ("Conflict", t.danger, Some(IconName::Warning)),
    };
    let busy = ws
        .edits
        .activity
        .get(target)
        .is_some_and(|a| a.schedule.busy());
    let action = |key: &str,
                  name: IconName,
                  label: &str,
                  tone: Option<rune::Color>,
                  run: fn(&mut Workspace, Target, &mut Tx)| {
        let target = target.clone();
        icon_text_button(
            format!("{key}/{i}"),
            name,
            label,
            Variant::Secondary,
            tone,
            t,
        )
        .h(24.)
        .font(type_::META)
        .on_press(move |s: &mut App, tx: &mut Tx| run(&mut s.ws, target.clone(), tx))
    };
    let path = visible(&remote(target)).into_owned();
    let mut first = row_bar().child(action(
        "edit-open",
        IconName::ExternalLink,
        "Open",
        None,
        |ws, target, tx| ws.open_edit_target(target, tx),
    ));
    if !busy && ws.edit_session(target).is_some() {
        first = first.child(action(
            "edit-upload",
            IconName::Upload,
            "Upload Now",
            None,
            |ws, target, tx| ws.request_upload(target, None, tx),
        ));
    }
    let mut second = row_bar().child(action(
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
    if !busy && edit.state == State::Synced {
        second = second.child(action(
            "edit-stop",
            IconName::Close,
            "Stop Editing",
            None,
            |ws, target, _| ws.remove_edit(target, false),
        ));
    }
    if !busy && edit.state != State::Synced {
        second = second.child(action(
            "edit-discard",
            IconName::Undo,
            "Discard Changes…",
            Some(t.danger),
            |ws, target, tx| ws.open_dialog(Dialog::Edit(EditDialog::Discard(target)), tx),
        ));
    }
    col()
        .key(format!("edit-row/{i}"))
        .gap(4.)
        .border_sides([1., 0., 0., 0.], t.border)
        .padding(12.)
        .child(
            row()
                .gap(8.)
                .justify_between()
                .child(
                    text(name(target))
                        .font(type_::BODY_MEDIUM)
                        .color(t.text)
                        .shrink()
                        .min_w(0.)
                        .truncate(),
                )
                .child(
                    row()
                        .child_exit(Transition::none())
                        .items_center()
                        .gap(4.)
                        .children(glyph.map(|glyph| sized(glyph, 14.).key("icon").color(color)))
                        .child(text(state).key("label").font(type_::META).color(color)),
                ),
        )
        .child(
            text(path.clone())
                .key(format!("edit-remote-path/{i}"))
                .font(type_::META)
                .color(t.secondary_text)
                .truncate()
                .help(path),
        )
        .child(first.mt(4.))
        .child(second)
}

fn row_bar() -> El {
    row().child_exit(Transition::none()).flex_wrap().gap(4.)
}

/// The strip under the session body: watcher errors, the unuploaded-changes
/// banner and the latest edit notice.
pub fn status(ws: &Workspace, id: &str, t: &Theme) -> El {
    let mut strip = col().key("edit-status").child_exit(Transition::none());
    if let Some(error) = &ws.edits.error {
        strip = strip.child(
            row()
                .key("edit-error")
                .items_start()
                .gap(8.)
                .px(8.)
                .py(4.)
                .child(sized(IconName::Error, 14.).color(t.danger).mt(2.))
                .child(
                    text(error.as_str())
                        .font(type_::BODY)
                        .color(t.danger)
                        .shrink()
                        .min_w(0.)
                        .wrap(),
                ),
        );
    }
    let pending = ws
        .edits
        .rows
        .iter()
        .filter(|row| row.target.server_id == id && row.state != State::Synced)
        .count();
    if pending > 0 && ws.edits.banner.contains(id) {
        let id = id.to_owned();
        strip = strip.child(motion::appear(
            row()
                .key("edit-banner")
                .items_center()
                .gap(8.)
                .px(8.)
                .py(4.)
                .fill(t.warning_bg)
                .child(sized(IconName::Warning, 14.).color(t.warning))
                .child(
                    text(if pending == 1 {
                        "1 file with unuploaded changes".to_owned()
                    } else {
                        format!("{pending} files with unuploaded changes")
                    })
                    .font(type_::BODY)
                    .color(t.warning),
                )
                .child(
                    button("edit-review", "Review", Variant::Secondary, t)
                        .h(24.)
                        .on_press(move |s: &mut App| {
                            s.ws.edits.banner.remove(&id);
                            s.ws.edits_popover = true;
                        }),
                ),
            -4.,
            t.still,
        ));
    }
    if let Some((target, (_, notice))) = ws
        .edits
        .activity
        .iter()
        .filter(|(target, _)| target.server_id == id)
        .filter_map(|(target, row)| row.notice.as_ref().map(|notice| (target, notice)))
        .max_by_key(|(_, (when, notice))| (matches!(notice, Notice::Uploading), *when))
    {
        let (caption, color, glyph) = match notice {
            Notice::Opening => (
                format!("Opening {}…", name(target)),
                t.secondary_text,
                IconName::Spinner,
            ),
            Notice::Uploading => (
                format!("Uploading changes to {}…", name(target)),
                t.secondary_text,
                IconName::Upload,
            ),
            Notice::Pending => (
                format!("{} · Unuploaded changes", name(target)),
                t.warning,
                IconName::Warning,
            ),
            Notice::Uploaded(time) => (
                format!(
                    "{} uploaded · {}",
                    name(target),
                    super::metadata::clock(*time)
                ),
                t.success,
                IconName::Check,
            ),
            Notice::Error(error) => (
                format!("{} · {error}", name(target)),
                t.danger,
                IconName::Error,
            ),
        };
        let glyph_icon = sized(glyph, 14.).color(color);
        let glyph_icon = if glyph == IconName::Spinner {
            motion::spin(glyph_icon)
        } else {
            glyph_icon
        };
        let mut bar = row()
            .key("edit-notice")
            .child_exit(Transition::none())
            .items_center()
            .gap(8.)
            .border_sides([1., 0., 0., 0.], t.border)
            .px(8.)
            .py(4.)
            .child(glyph_icon)
            .child(
                text(caption.clone())
                    .key("edit-caption")
                    .label(caption)
                    .font(type_::META)
                    .color(color)
                    .shrink()
                    .min_w(0.)
                    .truncate(),
            );
        if matches!(notice, Notice::Error(_)) && ws.edit_session(target).is_some() {
            let target = target.clone();
            bar = bar.child(
                button("edit-retry", "Retry", Variant::Secondary, t)
                    .h(24.)
                    .on_press(move |s: &mut App, tx: &mut Tx| {
                        if s.ws
                            .edits
                            .row(&target)
                            .is_some_and(|row| row.state != State::Synced)
                        {
                            s.ws.request_upload(target.clone(), None, tx);
                        } else {
                            s.ws.open_edit_target(target.clone(), tx);
                        }
                    }),
            );
        }
        strip = strip.child(bar);
    }
    strip
}

#[cfg(test)]
mod tests {
    use super::show_edit_count;

    #[test]
    fn edit_header_hides_the_count_until_there_is_an_edit() {
        assert!(!show_edit_count(0));
        assert!(show_edit_count(1));
        assert!(show_edit_count(4));
    }
}
