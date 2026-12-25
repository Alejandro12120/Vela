//! Copy, Cut and Paste of files, file drags out of the window and drops from
//! other apps. Rune's `ClipboardOffer` carries the forms file managers read
//! (`text/uri-list`, `x-special/gnome-copied-files`,
//! `application/x-kde-cutselection`, text and Vela's marker) and its `on_lost`
//! notice tells when another app takes the clipboard. A remote drag leaves the
//! window through `El::drag_out`: from the start on Linux, once its files are
//! staged (`native_drag`), and by Rune's hand-off at the window's edge
//! elsewhere.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicIsize, Ordering},
    },
};

use rune::{ClipboardOffer, DragImage, DragItem, Tx};
use vela_core::{
    Session,
    transfer::{Cancel, Direction, Event, ItemResult, Spec, Status},
};

use super::{
    Files, metadata,
    native_drag::NATIVE_DRAG,
    pane::{MoveFiles, Pane, PaneOut},
    share,
    source::{Side, Source},
    staging,
    transfers::TransferOrigin,
};
use crate::dev;

// Inbound drops from other apps. Windows is left out: its drop target is unverified.
pub const EXTERNAL_DROP: bool = cfg!(any(target_os = "macos", target_os = "linux"));
const EXTERNAL_DRAG: bool = cfg!(any(target_os = "macos", target_os = "linux"));

/// The MIME type marking Vela's own clipboard writes.
const MARKER_MIME: &str = "application/x-vela-clipboard";
/// The cut's token, carried beside the paths.
const CUT_MIME: &str = "application/x-vela-cut";

/// Bumped by every clipboard write from Vela and every loss of it.
static CHANGE: AtomicIsize = AtomicIsize::new(0);

pub fn change_count() -> isize {
    CHANGE.load(Ordering::SeqCst)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Purpose {
    Copy,
    Drag,
    Share,
}

impl Purpose {
    pub fn caption(self) -> &'static str {
        match self {
            Self::Copy => "Preparing to copy…",
            Self::Drag => "Preparing to drag…",
            Self::Share => "Preparing to share…",
        }
    }
}

#[derive(Default)]
pub struct Request {
    cancelled: AtomicBool,
    /// The stage was speculative and is no longer wanted: it leaves no row in
    /// the transfer strip and no message.
    silent: AtomicBool,
    worker: Mutex<Option<Cancel>>,
}

impl Request {
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.lock().unwrap().as_ref() {
            worker.cancel();
        }
    }

    fn discard(&self) {
        self.silent.store(true, Ordering::SeqCst);
        self.cancel();
    }

    fn attach(&self, worker: Cancel) {
        if self.cancelled.load(Ordering::SeqCst) {
            worker.cancel();
        }
        *self.worker.lock().unwrap() = Some(worker);
    }

    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    fn silent(&self) -> bool {
        self.silent.load(Ordering::SeqCst)
    }
}

#[derive(Default)]
pub struct PaneFinder {
    copy: Option<(Weak<Request>, Arc<[PathBuf]>)>,
    drag: Option<(Arc<Request>, Arc<[PathBuf]>)>,
    /// The last share from this pane.
    share: Weak<Request>,
    ready: HashMap<Arc<[PathBuf]>, Staged>,
    /// The selection whose drag staging hit the size limit. It stays silent
    /// until the drag leaves the window, since a drop inside Vela needs no staging.
    too_large: Option<Arc<[PathBuf]>>,
}

impl Drop for PaneFinder {
    fn drop(&mut self) {
        if let Some(request) = self
            .copy
            .as_ref()
            .and_then(|(request, _)| request.upgrade())
        {
            request.cancel();
        }
        if let Some((request, _)) = &self.drag {
            request.cancel();
        }
        if let Some(request) = self.share.upgrade() {
            request.cancel();
        }
    }
}

/// How a staging job ended.
enum Stage {
    Ready(Staged),
    Cancelled,
    TooLarge,
}

#[derive(Clone)]
pub struct Staged {
    directory: Arc<staging::Directory>,
    urls: Vec<(PathBuf, bool)>,
    sources: Vec<PathBuf>,
}

struct ClipboardCopy {
    staged: Staged,
    session: Session,
}

struct PaneCopy {
    from: u64,
    to: u64,
    paths: Arc<[PathBuf]>,
    clipboard_change: isize,
}

/// The last share: its files are being prepared, or its menu was asked for.
struct Share {
    request: Arc<Request>,
    /// Where the file menu was opened, in window coordinates.
    at: (f32, f32),
}

/// Files marked with Cut, waiting for a paste that moves them.
pub struct Cut {
    source: Source,
    paths: Arc<[PathBuf]>,
    rows: Rc<HashSet<PathBuf>>,
    /// The clipboard change count right after the cut was published. Any
    /// later copy, in Vela or another app, replaces it, so the last of Cut
    /// and Copy wins.
    change: isize,
}

impl Cut {
    fn alive(&self) -> bool {
        match &self.source {
            Source::Local => true,
            Source::Remote(session) => !session.is_closed(),
        }
    }

    fn on_clipboard(&self) -> bool {
        self.change == change_count()
    }
}

/// The state every pane shares: Vela's own clipboard copy, the pending cut and
/// the share.
#[derive(Default)]
pub struct FinderState {
    pending: Option<Arc<Request>>,
    pane_copy: Option<PaneCopy>,
    current: Option<ClipboardCopy>,
    active: Vec<Weak<staging::Directory>>,
    drag_directories: Vec<Arc<staging::Directory>>,
    share: Option<Share>,
    /// Staged copies that were shared. AirDrop and Mail read them after the
    /// share menu closes and don't say when they are done, so they stay until
    /// Vela quits.
    share_directories: Vec<Arc<staging::Directory>>,
    quitting: bool,
    cut: Option<Cut>,
    generation: u64,
}

pub type SharedFinder = Rc<RefCell<FinderState>>;

impl FinderState {
    pub fn cancel_copy(&mut self) {
        self.pane_copy = None;
        if let Some(request) = self.pending.take() {
            request.cancel();
        }
    }

    /// Stops preparing a share, and keeps its menu from opening if it hasn't.
    fn cancel_share(&mut self) {
        if let Some(share) = self.share.take() {
            share.request.cancel();
        }
    }

    /// Forgets the pending cut. Returns whether there was one.
    pub fn clear_cut(&mut self) -> bool {
        if self.cut.take().is_none() {
            return false;
        }
        dev::log("Finder cut: cleared");
        true
    }

    /// Forgets a cut from a session that is disconnecting or closed.
    pub fn forget_session(&mut self, session: &Session) {
        if self.cut.as_ref().is_some_and(
            |cut| matches!(&cut.source, Source::Remote(cut) if cut.same_connection(session)),
        ) {
            self.clear_cut();
        }
    }

    /// Forgets a cut whose clipboard text was replaced, for example by a copy
    /// in another app while Vela was in the background.
    pub fn check_cut(&mut self) {
        if self
            .cut
            .as_ref()
            .is_some_and(|cut| !cut.alive() || !cut.on_clipboard())
        {
            dev::log("Finder cut: superseded by the clipboard");
            self.clear_cut();
        }
    }

    #[cfg(all(test, unix))]
    pub fn cut_paths(&self) -> Option<Vec<PathBuf>> {
        self.cut.as_ref().map(|cut| cut.paths.to_vec())
    }

    /// The staged copies the clipboard still offers: the last copy, while
    /// no other copy replaced it.
    pub fn clipboard_paths(&self) -> Vec<PathBuf> {
        match (&self.current, &self.pane_copy) {
            (Some(copy), Some(pane)) if pane.clipboard_change == change_count() => copy
                .staged
                .urls
                .iter()
                .map(|(path, _)| path.clone())
                .collect(),
            _ => Vec::new(),
        }
    }

    pub fn begin_quit(&mut self) {
        self.cancel_copy();
        self.cancel_share();
        self.quitting = true;
    }

    /// Removes the staged copies nothing references, keeping those the
    /// clipboard still names.
    pub fn quit_cleanup(&mut self, clipboard: &[PathBuf]) {
        self.begin_quit();
        let root = staging::root().ok().filter(|path| path.is_dir());
        for directory in self.active.drain(..).filter_map(|stage| stage.upgrade()) {
            if staging::referenced(directory.path(), clipboard) {
                directory.keep();
            } else if let Err(error) = directory.remove() {
                dev::log(format_args!("Finder cache: {error}"));
            }
        }
        self.current = None;
        self.drag_directories.clear();
        self.share_directories.clear();
        if let Some(root) = root
            && let Err(error) = staging::cleanup(&root, clipboard)
        {
            dev::log(format_args!("Finder cache: {error}"));
        }
    }
}

/// Clears staged copies the clipboard no longer names, at startup.
pub fn initialize() {
    let cutoff = std::time::SystemTime::now();
    std::thread::spawn(move || match staging::root() {
        Ok(root) if root.is_dir() => {
            if let Err(error) = staging::cleanup_before(&root, &[], cutoff) {
                dev::log(format_args!("Finder cache: {error}"));
            }
        }
        Ok(_) => {}
        Err(error) => dev::log(format_args!("Finder cache: {error}")),
    });
}

/// What a paste does with the pending cut.
#[derive(Debug, PartialEq, Eq)]
pub enum CutPaste {
    Move,
    /// Every item already sits in the destination.
    SameFolder,
    IntoItself,
    /// The destination is on another server or computer.
    OtherFilesystem {
        from_local: bool,
    },
}

pub fn cut_paste(
    same_filesystem: bool,
    from_local: bool,
    paths: &[PathBuf],
    destination: &Path,
) -> CutPaste {
    if !same_filesystem {
        CutPaste::OtherFilesystem { from_local }
    } else if paths.iter().any(|path| destination.starts_with(path)) {
        CutPaste::IntoItself
    } else if paths.iter().all(|path| path.parent() == Some(destination)) {
        CutPaste::SameFolder
    } else {
        CutPaste::Move
    }
}

pub fn cut_notice(paste: &CutPaste) -> Option<&'static str> {
    match paste {
        CutPaste::Move | CutPaste::SameFolder => None,
        CutPaste::IntoItself => Some("A folder can't be moved into itself"),
        CutPaste::OtherFilesystem { from_local: true } => {
            Some("Cut files can only be moved within this computer. Use Copy to copy them here.")
        }
        CutPaste::OtherFilesystem { from_local: false } => {
            Some("Cut files can only be moved within the same server. Use Copy to copy them here.")
        }
    }
}

fn file_uri(path: &Path) -> String {
    use std::fmt::Write;
    let mut uri = String::from("file://");
    for byte in path.to_string_lossy().bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            write!(uri, "%{byte:02X}").unwrap();
        }
    }
    uri
}

/// The clipboard forms of a file copy or cut, marked as Vela's.
fn file_offer(paths: &[(PathBuf, bool)]) -> ClipboardOffer {
    let change = CHANGE.fetch_add(1, Ordering::SeqCst) + 1;
    let uris: Vec<_> = paths.iter().map(|(path, _)| file_uri(path)).collect();
    let plain = paths
        .iter()
        .map(|(path, _)| path.to_string_lossy())
        .collect::<Vec<_>>()
        .join("\n");
    ClipboardOffer::new()
        .files(paths.iter().map(|(path, _)| path.clone()))
        .mime(
            "x-special/gnome-copied-files",
            format!("copy\n{}", uris.join("\n")),
        )
        .mime("application/x-kde-cutselection", "0")
        .text(plain)
        .mime(MARKER_MIME, marker(change))
        .on_lost(move || lost(change))
}

/// The change whose clipboard ownership was lost and not yet checked. A
/// clipboard manager (such as `wl-clip-persist`) takes ownership right after
/// every write and serves the same forms, Vela's marker included, so a loss
/// only counts once the marker is gone.
static LOST: AtomicIsize = AtomicIsize::new(isize::MIN);

fn lost(change: isize) {
    LOST.store(change, Ordering::SeqCst);
}

/// Another app copied something: Vela's write is gone from the clipboard.
#[cfg(all(test, unix))]
pub fn copied_elsewhere() {
    lost(change_count());
    settle(None);
}

/// Whether the current clipboard write lost ownership and its marker has not
/// been read since.
pub fn unsettled() -> bool {
    LOST.load(Ordering::SeqCst) == change_count()
}

/// The marker Vela publishes with clipboard write `change`.
fn marker(change: isize) -> String {
    format!("{}:{change}", std::process::id())
}

/// Settles a lost ownership with the marker the clipboard holds now: the
/// change count moves on unless it is still Vela's write.
pub fn settle(held: Option<&[u8]>) {
    let change = LOST.swap(isize::MIN, Ordering::SeqCst);
    if change == isize::MIN || held.is_some_and(|bytes| bytes == marker(change).as_bytes()) {
        return;
    }
    if CHANGE
        .compare_exchange(change, change + 1, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
    {
        dev::log(format_args!(
            "File clipboard: ownership lost; generation {change} changed"
        ));
    }
}

/// Reads the clipboard's marker after a lost ownership, then runs `then`.
pub fn settled(tx: &mut Tx, then: impl FnOnce(&mut crate::App, &mut Tx) + 'static) {
    tx.read_clipboard_format(MARKER_MIME, move |s: &mut crate::App, held, tx| {
        settle(held.as_deref());
        then(s, tx);
    });
}

fn local_urls(paths: &[PathBuf]) -> Vec<(PathBuf, bool)> {
    paths
        .iter()
        .map(|path| (path.clone(), path.is_dir()))
        .collect()
}

pub fn external_drop_target(
    remote: bool,
    paths: &[PathBuf],
    root: &Path,
    folder: Option<&Path>,
) -> Option<PathBuf> {
    drop_target(remote, paths, root, folder, staging::root().ok().as_deref())
}

fn drop_target(
    remote: bool,
    paths: &[PathBuf],
    root: &Path,
    folder: Option<&Path>,
    staging_root: Option<&Path>,
) -> Option<PathBuf> {
    (remote && accepted_paths(paths, staging_root)).then(|| folder.unwrap_or(root).to_owned())
}

pub fn valid_external_paths(paths: &[PathBuf]) -> bool {
    accepted_paths(paths, staging::root().ok().as_deref())
}

fn accepted_paths(paths: &[PathBuf], staging_root: Option<&Path>) -> bool {
    absolute_paths(paths) && outside_staging(paths, staging_root)
}

/// Vela's own drag-out copies live in the staging root and reach other apps
/// as plain file paths. Uploading them back would send copies of remote
/// files to the server, so a drop holding any of them is refused. Without a
/// known staging root nothing is refused.
fn outside_staging(paths: &[PathBuf], staging_root: Option<&Path>) -> bool {
    let Some(root) = staging_root else {
        return true;
    };
    let canonical_root = root.canonicalize().ok();
    !paths.iter().any(|path| {
        match path.canonicalize() {
            Ok(path) => path.starts_with(canonical_root.as_deref().unwrap_or(root)),
            // A path that is already gone can only be compared as written.
            Err(_) => {
                path.starts_with(root)
                    || canonical_root
                        .as_deref()
                        .is_some_and(|r| path.starts_with(r))
            }
        }
    })
}

fn absolute_paths(paths: &[PathBuf]) -> bool {
    !paths.is_empty() && paths.iter().all(|path| path.is_absolute())
}

/// Where a selection over the staging limit cannot go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handoff {
    /// A drag out of the window.
    Drag,
    /// The system clipboard. `in_vela` tells whether pasting in the other pane
    /// still works, which needs a paired remote pane.
    Clipboard { in_vela: bool },
    /// The system's share menu.
    Share,
}

pub fn size_limit_message(handoff: Handoff) -> String {
    let limit = metadata::format_size(staging::BYTE_LIMIT);
    match handoff {
        Handoff::Drag => format!(
            "Files over {limit} can't be dragged to other apps. Drag them to the other pane instead."
        ),
        Handoff::Clipboard { in_vela: true } => format!(
            "Files over {limit} can't be pasted into other apps. Paste them in the other pane instead."
        ),
        Handoff::Clipboard { in_vela: false } => format!(
            "Files over {limit} can't be pasted into other apps. Press F5 to copy to the other pane instead."
        ),
        Handoff::Share => format!(
            "Files over {limit} can't be shared from a server. Copy them to this computer and share them from there instead."
        ),
    }
}

/// Why a drag leaving the window carries no files.
#[derive(Debug, PartialEq, Eq)]
pub enum DragBlocker {
    TooLarge,
    Preparing,
}

pub fn drag_blocker(too_large: bool, preparing: bool) -> Option<DragBlocker> {
    if too_large {
        Some(DragBlocker::TooLarge)
    } else if preparing {
        Some(DragBlocker::Preparing)
    } else {
        None
    }
}

fn prepare_error(purpose: Purpose) -> &'static str {
    if purpose == Purpose::Share {
        "Couldn't prepare the files to share"
    } else if cfg!(target_os = "linux") {
        "Couldn't prepare the files for the file manager"
    } else {
        "Couldn't prepare the files for Finder"
    }
}

fn ready_message() -> &'static str {
    if cfg!(target_os = "linux") {
        "Ready to paste in the file manager"
    } else {
        "Ready to paste in Finder"
    }
}

/// What the files view does for a pane's Finder actions.
pub enum FinderOut {
    Notice(String),
    Error(String),
}

impl Pane {
    pub fn shared(&self) -> std::cell::RefMut<'_, FinderState> {
        self.finder_shared.borrow_mut()
    }

    /// [`size_limit_message`], without its advice where there is no other pane.
    fn limit_message(&self, handoff: Handoff) -> String {
        let mut message = size_limit_message(handoff);
        if self.alone
            && let Some(end) = message.find(". ")
        {
            message.truncate(end + 1);
        }
        message
    }

    pub fn check_copy_selection(&mut self) {
        if let Some((request, selection)) = &self.finder.copy
            && (request.upgrade().is_none() || !self.selection_matches(selection))
        {
            if let Some(request) = request.upgrade() {
                request.cancel();
            }
            self.finder.copy = None;
        }
    }

    fn selection_matches(&self, selection: &[PathBuf]) -> bool {
        self.tree.selected.len() == selection.len()
            && selection
                .iter()
                .all(|path| self.tree.selected.contains(path.as_path()))
    }

    /// Cmd/Ctrl+C (`native`) or F4: a local selection goes on the clipboard
    /// as files; a remote one is staged first. Between two remote panes the
    /// paste relays directly.
    pub fn finder_copy(&mut self, native: bool, tx: &mut Tx) {
        let paths = self.tree.selected_paths();
        if paths.is_empty() {
            return;
        }
        let other_remote = self.other_remote;
        {
            let mut shared = self.shared();
            shared.clear_cut();
            shared.cancel_copy();
        }
        if self.source.side() == Side::Remote {
            let copy = other_remote.map(|to| PaneCopy {
                from: self.id,
                to,
                paths: paths.clone(),
                clipboard_change: change_count(),
            });
            let paired = copy.is_some();
            self.shared().pane_copy = copy;
            if native || !paired {
                self.begin_copy(paths, true);
            }
        } else {
            tx.copy_formats(file_offer(&local_urls(&paths)));
            let mut shared = self.shared();
            if shared
                .current
                .as_ref()
                .is_some_and(|copy| !staging::referenced(copy.staged.directory.path(), &paths))
            {
                shared.current = None;
            }
        }
    }

    /// `VELA_DEV_COPY`: stage these remote paths for the clipboard.
    pub fn dev_copy(&mut self, paths: Vec<PathBuf>) {
        self.shared().clear_cut();
        self.begin_copy(paths.into(), false);
    }

    fn begin_copy(&mut self, paths: Arc<[PathBuf]>, watch: bool) {
        let request = Arc::new(Request::default());
        if let Some(previous) = self.shared().pending.replace(request.clone()) {
            previous.cancel();
        }
        if watch {
            self.finder.copy = Some((Arc::downgrade(&request), paths.clone()));
        }
        self.stage(paths, Purpose::Copy, request);
    }

    /// Share… in the file menu, which was opened at `at`: the system's share
    /// menu for the selection. A remote one is staged first. A newer share
    /// replaces one that is still being prepared.
    pub fn share_selection(&mut self, at: (f32, f32)) {
        let paths = self.tree.selected_paths();
        if paths.is_empty() || self.shared().quitting {
            return;
        }
        let request = self.begin_share(at);
        if self.source.side() == Side::Remote {
            self.stage(paths, Purpose::Share, request);
        } else {
            self.open_share(local_urls(&paths), at, request);
        }
    }

    fn begin_share(&mut self, at: (f32, f32)) -> Arc<Request> {
        let request = Arc::new(Request::default());
        self.finder.share = Arc::downgrade(&request);
        let mut shared = self.shared();
        shared.cancel_share();
        shared.share = Some(Share {
            request: request.clone(),
            at,
        });
        request
    }

    fn open_share(&self, items: Vec<(PathBuf, bool)>, at: (f32, f32), request: Arc<Request>) {
        dev::log(format_args!("Share: {} paths", items.len()));
        let inbox = self.inbox().clone();
        share::open(items, at, request, move || {
            inbox.push(Box::new(|files: &mut Files, tx: &mut Tx| {
                let error = FinderOut::Error("Couldn't open the share menu".into());
                files.transfers.finder(error, tx);
            }));
        });
    }

    /// The staging of a share ended.
    fn finish_share(
        &mut self,
        request: &Arc<Request>,
        session: &Session,
        result: Result<Stage, String>,
    ) {
        let at = match &self.shared().share {
            Some(share) if Arc::ptr_eq(&share.request, request) => share.at,
            _ => return,
        };
        if request.cancelled() {
            return;
        }
        match result {
            Ok(Stage::Ready(_)) if session.is_closed() => {}
            Ok(Stage::Ready(staged)) => {
                self.shared().share_directories.push(staged.directory);
                self.open_share(staged.urls, at, request.clone());
            }
            Ok(Stage::Cancelled) => {}
            Ok(Stage::TooLarge) => self.finder_error(self.limit_message(Handoff::Share)),
            Err(error) => self.finder_error(error),
        }
    }

    pub fn invalidate_drag_cache(&mut self) {
        if let Some((request, _)) = self.finder.drag.take() {
            request.discard();
        }
        self.finder.ready.clear();
        self.finder.too_large = None;
    }

    /// A drop inside Vela downloads through the transfer queue, so the
    /// speculative staging of the dragged selection is not needed. A stage that
    /// already finished stays cached for the next drag out of the window.
    pub fn cancel_drag_stage(&mut self, paths: &[PathBuf]) {
        if self
            .finder
            .drag
            .as_ref()
            .is_some_and(|(_, pending)| pending.as_ref() == paths)
            && let Some((request, _)) = self.finder.drag.take()
        {
            dev::log("Finder: drag dropped inside Vela; staging cancelled");
            request.discard();
        }
    }

    /// A drag of `paths` from this pane started: a remote selection starts
    /// staging so it can leave the window as files.
    pub fn start_drag(&mut self, paths: Arc<[PathBuf]>) {
        if !EXTERNAL_DRAG || self.source.side() != Side::Remote {
            return;
        }
        if let Some(ready) = self.finder.ready.get(&paths)
            && ready.urls.iter().all(|(path, _)| path.exists())
        {
            return;
        }
        self.finder.ready.remove(&paths);
        if self.finder.too_large.as_ref() == Some(&paths) {
            return;
        }
        if self
            .finder
            .drag
            .as_ref()
            .is_some_and(|(request, pending)| &paths == pending && !request.cancelled())
        {
            return;
        }
        if let Some((previous, _)) = self.finder.drag.take() {
            previous.cancel();
        }
        let request = Arc::new(Request::default());
        self.finder.drag = Some((request.clone(), paths.clone()));
        self.stage(paths, Purpose::Drag, request);
    }

    /// The files a drag of `paths` carries out of the window, or why it carries
    /// none. Local Linux drags stay inside Vela: an app may take a drop as a
    /// move of the originals, and Dolphin's drop behaviour is unverified.
    pub fn drag_out_item(&self, paths: &Arc<[PathBuf]>) -> Option<DragItem> {
        if !EXTERNAL_DRAG || (cfg!(target_os = "linux") && self.source.side() == Side::Local) {
            return None;
        }
        let entries = if self.source.side() == Side::Local {
            local_urls(paths)
        } else if let Some(ready) = self.finder.ready.get(paths) {
            // A native drag can outlive the pane's cached view of this selection.
            let mut shared = self.finder_shared.borrow_mut();
            if !shared
                .drag_directories
                .iter()
                .any(|directory| Arc::ptr_eq(directory, &ready.directory))
            {
                shared.drag_directories.push(ready.directory.clone());
            }
            ready.urls.clone()
        } else {
            self.drag_left_window(paths);
            return None;
        };
        dev::log(format_args!(
            "drag out {:?}: {} paths",
            self.source.side(),
            entries.len()
        ));
        let item = entries
            .into_iter()
            .fold(DragItem::new(), |item, (path, _)| item.file(path));
        Some(if NATIVE_DRAG {
            // A copy only, though these are staged copies: Hyprland answers
            // an offer that allows Move with Move. No picture, as the panes
            // draw the chip.
            let item = item.within_app();
            match DragImage::rgba(1, 1, &[0; 4]) {
                Some(image) => item.image(image.size(1., 1.)),
                None => item,
            }
        } else if self.source.side() == Side::Remote {
            // A move is safe here, as it only empties the staging copy.
            item.allow_move()
        } else {
            item
        })
    }

    /// Whether a drag of `paths` starts as a native drag of staged copies. A
    /// row keeps the kind of drag it started with until that drag ends.
    pub fn drags_natively(&self, paths: &Arc<[PathBuf]>) -> bool {
        if !NATIVE_DRAG || self.source.side() != Side::Remote {
            return false;
        }
        if self.dragging {
            return self.native_drag;
        }
        self.finder
            .ready
            .get(paths)
            .is_some_and(|ready| ready.urls.iter().all(|(path, _)| path.exists()))
    }

    pub fn staged_paths(&self, paths: &Arc<[PathBuf]>) -> Vec<PathBuf> {
        self.finder.ready.get(paths).map_or_else(Vec::new, |ready| {
            ready.urls.iter().map(|(path, _)| path.clone()).collect()
        })
    }

    /// Says why a drag of `paths` left the window without files, if it could
    /// have carried them.
    pub fn drag_left_window(&self, paths: &Arc<[PathBuf]>) {
        if !EXTERNAL_DRAG || self.source.side() != Side::Remote {
            return;
        }
        let too_large = self.finder.too_large.as_ref() == Some(paths);
        let pending = self
            .finder
            .drag
            .as_ref()
            .is_some_and(|(request, pending)| !request.cancelled() && pending == paths);
        dev::log(format_args!(
            "remote drag out: no payload (too_large={too_large}, preparing={pending})"
        ));
        let message = match drag_blocker(too_large, pending) {
            Some(DragBlocker::TooLarge) => FinderOut::Error(self.limit_message(Handoff::Drag)),
            Some(DragBlocker::Preparing) => {
                FinderOut::Notice("Preparing… try dragging again when ready".into())
            }
            None => return,
        };
        self.push_files(move |files, tx| files.transfers.finder(message, tx));
    }

    #[cfg(all(test, target_os = "linux"))]
    pub fn stage_for_test(&mut self, source: &Path, copy: &Path, directory: staging::Directory) {
        // An earlier drag may still be staging the same file for real.
        if let Some((request, _)) = self.finder.drag.take() {
            request.cancel();
        }
        self.finder.ready.insert(
            Arc::from([source.to_path_buf()]),
            Staged {
                directory: Arc::new(directory),
                urls: vec![(copy.to_owned(), false)],
                sources: vec![source.to_owned()],
            },
        );
    }

    /// A drag of `source` that is still staging, or over the limit.
    #[cfg(all(test, target_os = "linux"))]
    pub fn block_drag_for_test(&mut self, source: &Path, too_large: bool) {
        let paths: Arc<[PathBuf]> = Arc::from([source.to_path_buf()]);
        self.finder.too_large = too_large.then(|| paths.clone());
        self.finder.drag = (!too_large).then(|| (Arc::new(Request::default()), paths));
    }

    /// Queues `work` for the files view on the next poll.
    pub fn push_files(&self, work: impl FnOnce(&mut Files, &mut Tx) + Send + 'static) {
        self.inbox().push(Box::new(work));
    }

    /// Cut rows to dim in this pane, when the cut came from the same filesystem.
    pub fn cut_rows(&self) -> Option<Rc<HashSet<PathBuf>>> {
        self.finder_shared
            .borrow()
            .cut
            .as_ref()
            .filter(|cut| cut.source.same_filesystem(&self.source))
            .map(|cut| cut.rows.clone())
    }

    /// Marks the selection to be moved by the next paste on the same
    /// filesystem. The clipboard receives the paths as plain text only, so
    /// other apps can neither move nor copy the files from it.
    pub fn finder_cut(&mut self, tx: &mut Tx) {
        let paths = self.tree.selected_paths();
        if paths.is_empty() {
            return;
        }
        let text = paths
            .iter()
            .map(|path| self.source.path_text(path))
            .collect::<Vec<_>>()
            .join("\n");
        let mut shared = self.finder_shared.borrow_mut();
        shared.cancel_copy();
        shared.generation += 1;
        let token = format!("vela-cut:{}:{}", std::process::id(), shared.generation);
        let change = CHANGE.fetch_add(1, Ordering::SeqCst) + 1;
        shared.cut = Some(Cut {
            source: self.source.clone(),
            rows: Rc::new(paths.iter().cloned().collect()),
            paths: paths.clone(),
            change,
        });
        drop(shared);
        tx.copy_formats(
            ClipboardOffer::new()
                .text(text)
                .mime(CUT_MIME, token)
                .mime(MARKER_MIME, marker(change))
                .on_lost(move || lost(change)),
        );
        dev::log(format_args!("Finder cut: {} paths", paths.len()));
    }

    /// Clears the cut when these sources are being moved, by paste or drag.
    pub fn cut_moved(&self, sources: &[PathBuf]) {
        let mut shared = self.shared();
        if shared.cut.as_ref().is_some_and(|cut| {
            cut.source.same_filesystem(&self.source)
                && cut.paths.iter().all(|path| sources.contains(path))
        }) {
            shared.clear_cut();
        }
    }

    /// Drops cut items that a fresh listing shows are gone.
    pub fn prune_cut(&self) {
        let mut shared = self.shared();
        let Some(cut) = shared
            .cut
            .as_ref()
            .filter(|cut| cut.source.same_filesystem(&self.source))
        else {
            return;
        };
        let remaining: Vec<PathBuf> = cut
            .paths
            .iter()
            .filter(|path| !self.tree.lists_without(path))
            .cloned()
            .collect();
        if remaining.len() == cut.paths.len() {
            return;
        }
        dev::log(format_args!(
            "Finder cut: {} items gone",
            cut.paths.len() - remaining.len()
        ));
        if remaining.is_empty() {
            shared.clear_cut();
        } else if let Some(cut) = &mut shared.cut {
            cut.rows = Rc::new(remaining.iter().cloned().collect());
            cut.paths = remaining.into();
        }
    }

    /// The folder a paste goes to: the selected folder under the cursor, or the root.
    pub fn paste_destination(&self) -> PathBuf {
        self.tree
            .cursor_index()
            .map(|index| &self.tree.rows[index])
            .filter(|row| {
                self.tree.selected.contains(row.path())
                    && row.entry().is_some_and(|entry| entry.is_directory())
            })
            .map_or_else(|| self.root().to_owned(), |row| row.path().to_path_buf())
    }

    /// Handles a paste while a cut is pending. Returns false when there is no
    /// cut, or when a later copy replaced it, so the paste copies as usual.
    fn paste_cut(&mut self, destination: &Path) -> bool {
        let mut shared = self.finder_shared.borrow_mut();
        let Some(cut) = &shared.cut else {
            return false;
        };
        if !cut.alive() || !cut.on_clipboard() {
            dev::log("Finder paste: cut superseded by the clipboard");
            shared.clear_cut();
            return false;
        }
        let paste = cut_paste(
            cut.source.same_filesystem(&self.source),
            cut.source.side() == Side::Local,
            &cut.paths,
            destination,
        );
        dev::log(format_args!("Finder paste: cut {paste:?}"));
        let move_files = MoveFiles {
            sources: cut.paths.to_vec(),
            folder: destination.to_owned(),
        };
        match paste {
            CutPaste::Move => {
                drop(shared);
                self.out.push(PaneOut::Move(move_files));
            }
            CutPaste::SameFolder => {
                shared.clear_cut();
            }
            CutPaste::IntoItself | CutPaste::OtherFilesystem { .. } => {
                if let Some(notice) = cut_notice(&paste) {
                    drop(shared);
                    self.out.push(PaneOut::Notice(notice.into()));
                }
            }
        }
        true
    }

    /// Cmd/Ctrl+V: move a pending cut, relay a copy from the other remote
    /// pane, or upload or download what the clipboard holds.
    pub fn finder_paste(&mut self, tx: &mut Tx) {
        if unsettled() {
            let id = self.id;
            settled(tx, move |s, tx| {
                if let Some(pane) = s.ws.file_pane_mut(id) {
                    pane.finder_paste(tx);
                }
                s.ws.dispatch_files(tx);
            });
            return;
        }
        let destination = self.paste_destination();
        if self.paste_cut(&destination) {
            return;
        }
        let relay = self.shared().pane_copy.as_ref().and_then(|copy| {
            (copy.to == self.id
                && Some(copy.from) == self.other_remote
                && copy.clipboard_change == change_count())
            .then(|| copy.paths.to_vec())
        });
        if let Some(paths) = relay {
            dev::log("Finder paste: relay");
            self.out.push(PaneOut::CopyFromOther(paths, destination));
            return;
        }
        let id = self.id;
        tx.read_clipboard(move |s: &mut crate::App, content, tx| {
            let paths = content.files().to_vec();
            s.ws.finder_paste_paths(id, paths, destination, tx);
        });
    }

    /// The clipboard's files arrived for a paste into `destination`.
    pub fn paste_paths(&mut self, paths: Vec<PathBuf>, destination: PathBuf) {
        if !absolute_paths(&paths) {
            return;
        }
        let shared = self.finder_shared.borrow();
        if let Source::Remote(session) = &self.source {
            let origin = shared
                .current
                .as_ref()
                .filter(|copy| staging::referenced(copy.staged.directory.path(), &paths))
                .map_or_else(
                    || {
                        dev::log("Finder paste: upload");
                        TransferOrigin::Session(session.clone())
                    },
                    |copy| {
                        dev::log("Finder paste: staged upload");
                        TransferOrigin::StagedUpload(session.clone(), copy.staged.directory.clone())
                    },
                );
            drop(shared);
            self.out.push(PaneOut::Enqueue(
                origin,
                Spec {
                    direction: Direction::Upload,
                    sources: paths,
                    destination,
                },
            ));
        } else {
            let copied = shared
                .current
                .as_ref()
                .filter(|copy| copy.staged.urls.iter().map(|(path, _)| path).eq(&paths))
                .map(|copy| (copy.session.clone(), copy.staged.sources.clone()));
            drop(shared);
            match copied {
                Some((session, _)) if session.is_closed() => self.out.push(PaneOut::Notice(
                    "The server these files are from isn't connected".into(),
                )),
                Some((session, sources)) => self.out.push(PaneOut::Enqueue(
                    TransferOrigin::Session(session),
                    Spec {
                        direction: Direction::Download,
                        sources,
                        destination,
                    },
                )),
                None => self.out.push(PaneOut::Notice(
                    "Pasting local files here is unavailable".into(),
                )),
            }
        }
    }

    /// Files dropped from another app onto a remote folder or the pane.
    pub fn finder_drop(&mut self, paths: &[PathBuf], folder: Option<&Path>) {
        if let Source::Remote(session) = &self.source
            && let Some(destination) = external_drop_target(true, paths, self.root(), folder)
        {
            self.out.push(PaneOut::Enqueue(
                TransferOrigin::Session(session.clone()),
                Spec {
                    direction: Direction::Upload,
                    sources: paths.to_vec(),
                    destination,
                },
            ));
        }
    }

    fn finder_error(&self, error: String) {
        self.push_files(move |files, tx| files.transfers.finder(FinderOut::Error(error), tx));
    }

    fn stage(&mut self, paths: Arc<[PathBuf]>, purpose: Purpose, request: Arc<Request>) {
        let Source::Remote(session) = &self.source else {
            request.cancel();
            return;
        };
        let session = session.clone();
        let mut shared = self.finder_shared.borrow_mut();
        if shared.quitting {
            request.cancel();
            return;
        }
        let directory = match staging::root().and_then(|root| staging::create(&root)) {
            Ok(directory) => Arc::new(directory),
            Err(error) => {
                request.cancel();
                drop(shared);
                self.finder_error(error.to_string());
                return;
            }
        };
        shared
            .active
            .retain(|directory| directory.strong_count() > 0);
        shared.active.push(Arc::downgrade(&directory));
        drop(shared);
        let id = self.id;
        let inbox = self.inbox().clone();
        std::thread::Builder::new()
            .name("vela-stage".into())
            .spawn(move || {
                let result = stage_job(&inbox, &session, &paths, purpose, &request, directory);
                inbox.push(Box::new(move |files: &mut Files, tx: &mut Tx| {
                    if let Some(pane) = files.pane_mut(id) {
                        pane.finish_stage(paths, purpose, &request, session, result, tx);
                    }
                }));
            })
            .expect("staging thread");
    }

    fn finish_stage(
        &mut self,
        paths: Arc<[PathBuf]>,
        purpose: Purpose,
        request: &Arc<Request>,
        session: Session,
        result: Result<Stage, String>,
        tx: &mut Tx,
    ) {
        if purpose == Purpose::Share {
            self.finish_share(request, &session, result);
            return;
        }
        self.check_copy_selection();
        if purpose == Purpose::Copy {
            let mut shared = self.shared();
            if !shared
                .pending
                .as_ref()
                .is_some_and(|pending| Arc::ptr_eq(request, pending))
            {
                return;
            }
            shared.pending = None;
            drop(shared);
            self.finder.copy = None;
        } else if self
            .finder
            .drag
            .as_ref()
            .is_some_and(|(pending, _)| Arc::ptr_eq(request, pending))
        {
            self.finder.drag = None;
        } else {
            return;
        }
        if request.cancelled() {
            return;
        }
        let staged = match result {
            Ok(Stage::Ready(staged)) => staged,
            Ok(Stage::Cancelled) => return,
            Ok(Stage::TooLarge) => {
                if purpose == Purpose::Drag {
                    dev::log("Finder: drag over the size limit; silent until it leaves the window");
                    self.finder.too_large = Some(paths);
                } else {
                    let in_vela = self
                        .shared()
                        .pane_copy
                        .as_ref()
                        .is_some_and(|copy| copy.from == self.id && copy.paths == paths);
                    self.finder_error(self.limit_message(Handoff::Clipboard { in_vela }));
                }
                return;
            }
            Err(error) => {
                self.finder_error(error);
                return;
            }
        };
        let message = if purpose == Purpose::Copy {
            tx.copy_formats(file_offer(&staged.urls));
            dev::log(format_args!(
                "Finder: clipboard ready ({} paths)",
                staged.urls.len()
            ));
            let mut shared = self.shared();
            if let Some(copy) = &mut shared.pane_copy
                && copy.from == self.id
                && copy.paths == paths
            {
                copy.clipboard_change = change_count();
            }
            shared.current = Some(ClipboardCopy { staged, session });
            ready_message()
        } else {
            self.finder.ready.insert(paths, staged);
            "Ready to drag"
        };
        let message = message.to_owned();
        self.push_files(move |files, tx| files.transfers.finder(FinderOut::Notice(message), tx));
    }
}

/// Stages `paths` into `directory`, reporting progress to the transfer strip.
fn stage_job(
    inbox: &crate::worker::Inbox<super::Job>,
    session: &Session,
    paths: &[PathBuf],
    purpose: Purpose,
    request: &Arc<Request>,
    directory: Arc<staging::Directory>,
) -> Result<Stage, String> {
    if request.cancelled() {
        return Ok(Stage::Cancelled);
    }
    let job = crate::worker::block_on(session.enqueue_staging(
        paths.to_vec(),
        directory.path().to_owned(),
        staging::BYTE_LIMIT,
    ))
    .map_err(|error| error.to_string())?;
    request.attach(job.cancel.clone());
    let id = job.id;
    if !request.silent() {
        let cancel = job.cancel.clone();
        inbox.push(Box::new(move |files: &mut Files, _: &mut Tx| {
            files.transfers.track_stage(id, cancel, purpose)
        }));
    }
    let mut staged = Staged {
        directory,
        urls: Vec::new(),
        sources: Vec::new(),
    };
    let mut too_large = None;
    while let Ok(event) = crate::worker::block_on(job.events.recv()) {
        dev::log(format_args!("Finder {id}: {event:?}"));
        match &event {
            Event::Item {
                source,
                destination: Some(destination),
                result,
            } if destination.parent() == Some(staged.directory.path())
                && matches!(result, ItemResult::Copied | ItemResult::Directory) =>
            {
                staged
                    .urls
                    .push((destination.clone(), *result == ItemResult::Directory));
                staged.sources.push(source.clone());
            }
            Event::SizeLimit(bytes) => too_large = Some(*bytes),
            _ => {}
        }
        let status = match &event {
            Event::Finished(summary) => Some(summary.status),
            _ => None,
        };
        // A drag stage that was dropped, or that is too large, shows
        // nothing: the drag only explains the limit on leaving the window.
        let hidden = request.silent() || (purpose == Purpose::Drag && too_large.is_some());
        if hidden {
            inbox.push(Box::new(move |files: &mut Files, _: &mut Tx| {
                files.transfers.discard_stage(id)
            }));
        } else {
            inbox.push(Box::new(move |files: &mut Files, _: &mut Tx| {
                files.transfers.stage_event(id, event)
            }));
        }
        if let Some(status) = status {
            if too_large.is_some() {
                return Ok(Stage::TooLarge);
            }
            return match status {
                Status::Cancelled => Ok(Stage::Cancelled),
                Status::Completed if !staged.urls.is_empty() => Ok(Stage::Ready(staged)),
                _ => Err(prepare_error(purpose).into()),
            };
        }
    }
    Err("The session ended while preparing the files".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_limit_messages_name_the_limit_and_a_way_forward() {
        assert_eq!(
            size_limit_message(Handoff::Drag),
            "Files over 2 GB can't be dragged to other apps. Drag them to the other pane instead."
        );
        assert_eq!(
            size_limit_message(Handoff::Clipboard { in_vela: true }),
            "Files over 2 GB can't be pasted into other apps. Paste them in the other pane instead."
        );
        assert_eq!(
            size_limit_message(Handoff::Clipboard { in_vela: false }),
            "Files over 2 GB can't be pasted into other apps. Press F5 to copy to the other pane instead."
        );
        assert_eq!(
            size_limit_message(Handoff::Share),
            "Files over 2 GB can't be shared from a server. Copy them to this computer and share them from there instead."
        );
    }

    fn pane() -> Pane {
        Pane::new(
            super::super::next_pane_id(),
            super::super::Slot::Left,
            Source::Local,
            PathBuf::from("/"),
            Default::default(),
            Default::default(),
            Default::default(),
        )
    }

    #[test]
    fn a_drop_inside_vela_discards_only_the_matching_pending_stage() {
        let mut pane = pane();
        let paths: Arc<[PathBuf]> = [PathBuf::from("/a"), PathBuf::from("/b")].into();
        let request = Arc::new(Request::default());
        pane.finder.drag = Some((request.clone(), paths.clone()));
        pane.cancel_drag_stage(&[PathBuf::from("/other")]);
        assert!(pane.finder.drag.is_some() && !request.cancelled());

        pane.cancel_drag_stage(&paths);
        assert!(pane.finder.drag.is_none());
        assert!(request.cancelled() && request.silent());
    }

    #[test]
    fn a_drop_inside_vela_keeps_a_finished_stage_for_the_next_drag() {
        let mut pane = pane();
        let cache = tempfile::tempdir().unwrap();
        let directory = Arc::new(staging::create(&cache.path().join("staging")).unwrap());
        let paths: Arc<[PathBuf]> = [PathBuf::from("/ready")].into();
        pane.finder.ready.insert(
            paths.clone(),
            Staged {
                urls: vec![(directory.path().join("ready"), false)],
                directory,
                sources: paths.to_vec(),
            },
        );
        pane.cancel_drag_stage(&paths);
        assert!(pane.finder.ready.contains_key(&paths));
    }

    #[test]
    fn refreshing_discards_the_pending_stage_and_forgets_the_size_limit() {
        let mut pane = pane();
        let paths: Arc<[PathBuf]> = [PathBuf::from("/big")].into();
        let request = Arc::new(Request::default());
        pane.finder.drag = Some((request.clone(), paths.clone()));
        pane.finder.too_large = Some(paths);
        pane.invalidate_drag_cache();
        assert!(pane.finder.drag.is_none() && pane.finder.too_large.is_none());
        assert!(request.cancelled() && request.silent());
    }

    #[test]
    fn a_too_large_drag_explains_itself_before_a_pending_one() {
        assert_eq!(drag_blocker(true, true), Some(DragBlocker::TooLarge));
        assert_eq!(drag_blocker(true, false), Some(DragBlocker::TooLarge));
        assert_eq!(drag_blocker(false, true), Some(DragBlocker::Preparing));
        assert_eq!(drag_blocker(false, false), None);
    }

    #[test]
    fn external_drops_resolve_folder_or_remote_root_only() {
        #[cfg(unix)]
        let paths = [PathBuf::from("/Finder/item")];
        #[cfg(windows)]
        let paths = [PathBuf::from(r"C:\Explorer\item")];
        let root = Path::new("/remote");
        let folder = Path::new("/remote/folder");
        assert_eq!(
            external_drop_target(true, &paths, root, Some(folder)),
            Some(folder.into())
        );
        assert_eq!(
            external_drop_target(true, &paths, root, None),
            Some(root.into())
        );
        assert_eq!(external_drop_target(false, &paths, root, None), None);
        assert_eq!(external_drop_target(true, &[], root, None), None);
        assert_eq!(
            external_drop_target(true, &[PathBuf::from("relative")], root, None),
            None
        );
    }

    #[test]
    fn staged_copies_are_refused_as_external_drops() {
        let temp = tempfile::tempdir().unwrap();
        let staging_root = temp.path().join("staging");
        let outside = temp.path().join("outside");
        std::fs::create_dir_all(staging_root.join("handoff-1")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let staged = staging_root.join("handoff-1/report.txt");
        let other = outside.join("notes.txt");
        std::fs::write(&staged, "staged").unwrap();
        std::fs::write(&other, "other").unwrap();
        let root = Path::new("/remote");
        let target = |paths: &[PathBuf], staging: Option<&Path>| {
            drop_target(true, paths, root, None, staging)
        };

        assert_eq!(
            target(std::slice::from_ref(&staged), Some(&staging_root)),
            None
        );
        assert_eq!(
            target(&[staging_root.join("handoff-1")], Some(&staging_root)),
            None
        );
        assert_eq!(
            target(&[other.clone(), staged.clone()], Some(&staging_root)),
            None
        );
        assert_eq!(
            target(&[staged.clone(), other.clone()], Some(&staging_root)),
            None
        );
        assert_eq!(
            target(std::slice::from_ref(&other), Some(&staging_root)),
            Some(root.into())
        );
        // A prefix that is not a path component is outside.
        let sibling = temp.path().join("staging-old");
        std::fs::create_dir_all(&sibling).unwrap();
        let sibling_file = sibling.join("a");
        std::fs::write(&sibling_file, "a").unwrap();
        assert_eq!(
            target(&[sibling_file], Some(&staging_root)),
            Some(root.into())
        );
        // An unknown staging root never blocks a drop.
        assert_eq!(
            target(std::slice::from_ref(&staged), None),
            Some(root.into())
        );
        // The folder row decides the destination only for accepted drops.
        assert_eq!(
            drop_target(
                true,
                &[other],
                root,
                Some(Path::new("/remote/folder")),
                Some(&staging_root)
            ),
            Some("/remote/folder".into())
        );
    }

    #[test]
    fn staged_copies_are_found_through_dots_and_missing_files() {
        let temp = tempfile::tempdir().unwrap();
        let staging_root = temp.path().join("staging");
        std::fs::create_dir_all(staging_root.join("handoff-1")).unwrap();
        std::fs::create_dir_all(temp.path().join("outside")).unwrap();
        let staged = staging_root.join("handoff-1/a.txt");
        std::fs::write(&staged, "a").unwrap();

        let dotted = temp.path().join("outside/../staging/handoff-1/a.txt");
        assert!(!outside_staging(&[dotted], Some(&staging_root)));
        // Leaving staging through `..` is outside, whatever the text says.
        let leaving = staging_root.join("handoff-1/../../outside");
        assert!(outside_staging(&[leaving], Some(&staging_root)));
        // A staged copy that was already cleaned up is still refused.
        let gone = staging_root.join("handoff-1/gone.txt");
        assert!(!outside_staging(&[gone], Some(&staging_root)));
        // A missing staging root cannot contain existing files.
        let missing_root = temp.path().join("never-created");
        assert!(outside_staging(&[staged], Some(&missing_root)));
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_staging_paths_are_refused() {
        let temp = tempfile::tempdir().unwrap();
        let real = temp.path().join("real-staging");
        std::fs::create_dir_all(real.join("handoff-1")).unwrap();
        let staged = real.join("handoff-1/a.txt");
        std::fs::write(&staged, "a").unwrap();
        let linked_root = temp.path().join("linked-staging");
        std::os::unix::fs::symlink(&real, &linked_root).unwrap();
        let outside = temp.path().join("outside.txt");
        std::fs::write(&outside, "o").unwrap();
        let link_to_staged = temp.path().join("link-to-staged");
        std::os::unix::fs::symlink(&staged, &link_to_staged).unwrap();

        // Root configured through a symlink, drop through the real path.
        assert!(!outside_staging(
            std::slice::from_ref(&staged),
            Some(&linked_root)
        ));
        // Root real, drop through the symlinked path.
        assert!(!outside_staging(
            &[linked_root.join("handoff-1/a.txt")],
            Some(&real)
        ));
        // A symlink elsewhere that points into staging.
        assert!(!outside_staging(&[link_to_staged], Some(&real)));
        assert!(outside_staging(&[outside], Some(&linked_root)));
    }

    #[test]
    fn paste_rules_follow_drag_moves() {
        let paths = |list: &[&str]| list.iter().map(PathBuf::from).collect::<Vec<_>>();
        let root = Path::new("/r");
        assert_eq!(
            cut_paste(false, true, &paths(&["/r/a"]), root),
            CutPaste::OtherFilesystem { from_local: true }
        );
        assert_eq!(
            cut_paste(true, false, &paths(&["/r/dir"]), Path::new("/r/dir")),
            CutPaste::IntoItself
        );
        assert_eq!(
            cut_paste(
                true,
                false,
                &paths(&["/r/a", "/r/dir"]),
                Path::new("/r/dir/sub")
            ),
            CutPaste::IntoItself
        );
        assert_eq!(
            cut_paste(true, false, &paths(&["/r/a", "/r/b"]), root),
            CutPaste::SameFolder
        );
        assert_eq!(
            cut_paste(
                true,
                false,
                &paths(&["/r/a", "/r/dir/b"]),
                Path::new("/r/dir")
            ),
            CutPaste::Move
        );
        assert_eq!(cut_notice(&CutPaste::Move), None);
        assert_eq!(cut_notice(&CutPaste::SameFolder), None);
        assert_eq!(
            cut_notice(&CutPaste::OtherFilesystem { from_local: false }),
            Some("Cut files can only be moved within the same server. Use Copy to copy them here.")
        );
    }

    #[test]
    fn file_uris_escape_reserved_bytes() {
        assert_eq!(
            file_uri(Path::new("/tmp/a b#ñ.txt")),
            "file:///tmp/a%20b%23%C3%B1.txt"
        );
    }

    /// Shares from a remote pane whose staging ended as each test says.
    #[cfg(unix)]
    mod sharing {
        use super::*;
        use crate::{files::share::tests::OPENED, test_support::SftpServer};

        const AT: (f32, f32) = (200., 130.);

        struct Remote {
            pane: Pane,
            session: Session,
            cache: tempfile::TempDir,
            _sftp: SftpServer,
        }

        impl Remote {
            fn start() -> Option<Self> {
                let sftp = SftpServer::start()?;
                let session = sftp.session.clone();
                Some(Self {
                    pane: Pane::new(
                        super::super::super::next_pane_id(),
                        super::super::super::Slot::Right,
                        Source::Remote(session.clone()),
                        PathBuf::from("/"),
                        Default::default(),
                        Default::default(),
                        Default::default(),
                    ),
                    session,
                    cache: tempfile::tempdir().unwrap(),
                    _sftp: sftp,
                })
            }

            /// A finished stage of `name`, and its folder.
            fn staged(&self, name: &str) -> (Stage, PathBuf) {
                let directory = staging::create(self.cache.path()).unwrap();
                let path = directory.path().to_owned();
                std::fs::write(path.join(name), name).unwrap();
                let staged = Staged {
                    urls: vec![(path.join(name), false)],
                    directory: Arc::new(directory),
                    sources: vec![Path::new("/").join(name)],
                };
                (Stage::Ready(staged), path)
            }

            fn finish(&mut self, request: &Arc<Request>, result: Result<Stage, String>) {
                self.pane.finish_share(request, &self.session, result);
            }
        }

        /// The names shared since the last call.
        fn opened() -> Vec<String> {
            OPENED
                .take()
                .iter()
                .flat_map(|share| &share.items)
                .map(|(path, _)| path.file_name().unwrap().to_string_lossy().into_owned())
                .collect()
        }

        #[test]
        fn shared_copies_stay_until_vela_quits() {
            let Some(mut remote) = Remote::start() else {
                return;
            };
            let mut folders = Vec::new();
            for name in ["a ñ.txt", "b.txt"] {
                let request = remote.pane.begin_share(AT);
                let (stage, folder) = remote.staged(name);
                remote.finish(&request, Ok(stage));
                assert_eq!(opened(), [name]);
                folders.push(folder);
            }
            // The pane goes with its connection, but AirDrop may still be reading.
            let shared = remote.pane.finder_shared.clone();
            drop(remote.pane);
            staging::cleanup(remote.cache.path(), &[]).unwrap();
            assert!(folders[0].join("a ñ.txt").exists() && folders[1].join("b.txt").exists());
            shared.borrow_mut().quit_cleanup(&[]);
            assert!(folders.iter().all(|folder| !folder.exists()));
        }

        #[test]
        fn only_the_share_still_wanted_opens() {
            type Meanwhile = fn(&mut Remote, &Arc<Request>);
            let cases: [(&str, Meanwhile); 4] = [
                ("cancelled", |_, request| request.cancel()),
                ("replaced by a newer one", |remote, _| {
                    remote.pane.begin_share((1., 1.));
                }),
                ("the session closed", |remote, _| {
                    let _ = crate::worker::block_on(remote.session.disconnect());
                    crate::worker::block_on(remote.session.closed());
                }),
                ("Vela is quitting", |remote, _| {
                    remote.pane.shared().begin_quit();
                }),
            ];
            for (name, meanwhile) in cases {
                let Some(mut remote) = Remote::start() else {
                    return;
                };
                let request = remote.pane.begin_share(AT);
                meanwhile(&mut remote, &request);
                let (stage, folder) = remote.staged("a.txt");
                remote.finish(&request, Ok(stage));
                assert!(opened().is_empty(), "{name}");
                assert!(!folder.exists(), "{name}: its copies go");
            }
        }

        #[test]
        fn a_share_that_was_not_prepared_opens_nothing() {
            let Some(mut remote) = Remote::start() else {
                return;
            };
            for result in [
                Ok(Stage::Cancelled),
                Ok(Stage::TooLarge),
                Err("No space left".to_owned()),
            ] {
                let request = remote.pane.begin_share(AT);
                remote.finish(&request, result);
                assert!(opened().is_empty());
            }
        }

        /// The menu itself opens a moment later, so it asks the request again.
        #[test]
        fn a_menu_about_to_open_is_called_off_with_its_pane_or_by_a_newer_one() {
            let wanted = || !OPENED.with_borrow(|opened| opened[0].request.cancelled());
            for newer in [true, false] {
                let Some(mut remote) = Remote::start() else {
                    return;
                };
                let request = remote.pane.begin_share(AT);
                let (stage, _) = remote.staged("a.txt");
                remote.finish(&request, Ok(stage));
                assert!(wanted());
                if newer {
                    remote.pane.begin_share(AT);
                } else {
                    drop(remote);
                }
                assert!(!wanted());
                OPENED.take();
            }
        }

        #[test]
        fn a_share_leaves_a_pending_copy_cut_and_drag_alone() {
            let Some(mut remote) = Remote::start() else {
                return;
            };
            let paths: Arc<[PathBuf]> = [PathBuf::from("/a.txt")].into();
            let (copy, drag) = (Arc::new(Request::default()), Arc::new(Request::default()));
            remote.pane.finder.copy = Some((Arc::downgrade(&copy), paths.clone()));
            remote.pane.finder.drag = Some((drag.clone(), paths.clone()));
            {
                let mut shared = remote.pane.shared();
                shared.pending = Some(copy.clone());
                shared.cut = Some(Cut {
                    source: Source::Local,
                    rows: Rc::new(paths.iter().cloned().collect()),
                    paths: paths.clone(),
                    change: change_count(),
                });
            }
            let request = remote.pane.begin_share(AT);
            let (stage, _) = remote.staged("a.txt");
            remote.finish(&request, Ok(stage));
            assert_eq!(opened(), ["a.txt"]);

            assert!(!copy.cancelled() && !drag.cancelled());
            let finder = &remote.pane.finder;
            assert!(finder.copy.is_some() && finder.drag.is_some() && finder.ready.is_empty());
            let shared = remote.pane.shared();
            assert!(shared.pending.is_some() && shared.cut.is_some() && shared.current.is_none());
        }
    }
}
