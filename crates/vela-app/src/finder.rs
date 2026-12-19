use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    sync::Arc,
};

use gpui::{
    App, ClipboardEntry, ClipboardItem, Context, Div, EntityId, ExternalDragPayload, ExternalPaths,
    FileDragPaths, Global, Stateful, WeakEntity, Window, prelude::*,
};
use vela_core::{
    Session,
    transfer::{Cancel, Direction, Event, ItemResult, Spec, Status},
};

use super::{
    MoveFiles, Pane, Source,
    operations::{Drag, Side},
};
use crate::{dev, file_metadata, staging, transfers_view::TransferOrigin};

#[cfg(target_os = "macos")]
use crate::pasteboard_macos as pasteboard;

#[cfg(target_os = "linux")]
use crate::pasteboard_linux as pasteboard;

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod pasteboard {
    use std::{io, path::PathBuf};

    pub fn available() -> bool {
        false
    }

    pub fn change_count() -> isize {
        0
    }

    pub fn paths() -> Vec<PathBuf> {
        Vec::new()
    }

    pub fn write(_: &[(PathBuf, bool)]) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "File clipboard unavailable",
        ))
    }
}

const EXTERNAL_DRAG: bool = cfg!(any(target_os = "macos", target_os = "linux"));
// Inbound drops from other apps. Windows is left out: its drop target is unverified.
pub(super) const EXTERNAL_DROP: bool = cfg!(any(target_os = "macos", target_os = "linux"));

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Purpose {
    Copy,
    Drag,
}

impl Purpose {
    pub fn caption(self) -> &'static str {
        match self {
            Self::Copy => "Preparing to copy…",
            Self::Drag => "Preparing to drag…",
        }
    }
}

#[derive(Default)]
struct Request {
    cancelled: Cell<bool>,
    /// The stage was speculative and is no longer wanted: it leaves no row in
    /// the transfer strip and no message.
    silent: Cell<bool>,
    worker: RefCell<Option<Cancel>>,
}

impl Request {
    fn cancel(&self) {
        self.cancelled.set(true);
        if let Some(worker) = self.worker.borrow().as_ref() {
            worker.cancel();
        }
    }

    fn discard(&self) {
        self.silent.set(true);
        self.cancel();
    }

    fn attach(&self, worker: Cancel) {
        if self.cancelled.get() {
            worker.cancel();
        }
        self.worker.replace(Some(worker));
    }
}

#[derive(Default)]
pub(super) struct PaneFinder {
    copy: Option<(Weak<Request>, Arc<[PathBuf]>)>,
    drag: Option<(Rc<Request>, Arc<[PathBuf]>)>,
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
    }
}

/// How a staging job ended.
enum Stage {
    Ready(Staged),
    Cancelled,
    TooLarge,
}

struct Staged {
    directory: Rc<staging::Directory>,
    urls: Vec<(PathBuf, bool)>,
    sources: Vec<PathBuf>,
}

struct ClipboardCopy {
    staged: Staged,
    session: Session,
}

struct PaneCopy {
    from: EntityId,
    to: EntityId,
    paths: Arc<[PathBuf]>,
    clipboard_change: isize,
}

#[derive(Default)]
struct FinderClipboard {
    pending: Option<Rc<Request>>,
    pane_copy: Option<PaneCopy>,
    current: Option<ClipboardCopy>,
    active: Vec<Weak<staging::Directory>>,
    drag_directories: Vec<Rc<staging::Directory>>,
    quitting: bool,
}

impl Global for FinderClipboard {}

/// Files marked with Cut, waiting for a paste that moves them. It is kept
/// apart from `FinderClipboard` so panes redraw their dimmed rows only when it
/// changes.
#[derive(Default)]
pub(crate) struct PendingCut {
    cut: Option<Cut>,
    generation: u64,
}

impl Global for PendingCut {}

struct Cut {
    source: Source,
    paths: Arc<[PathBuf]>,
    rows: Rc<HashSet<PathBuf>>,
    origin: WeakEntity<Pane>,
    /// The text published on the system clipboard, one path per line, and the
    /// metadata that tells this cut apart from a later copy of the same text.
    text: String,
    token: String,
}

impl Cut {
    fn alive(&self) -> bool {
        match &self.source {
            Source::Local => true,
            Source::Remote(session) => !session.is_closed(),
        }
    }

    /// Whether the system clipboard still holds this cut. Any later copy, in
    /// Vela or another app, replaces it, so the last of Cut and Copy wins.
    fn on_clipboard(&self, cx: &App) -> bool {
        cx.read_from_clipboard().is_some_and(|item| {
            item.entries.iter().any(|entry| {
                matches!(entry, ClipboardEntry::String(string)
                    if string.text == self.text
                        // X11 drops the metadata; the text alone must then match.
                        && string.metadata.as_ref().is_none_or(|token| *token == self.token))
            })
        })
    }
}

/// What a paste does with the pending cut.
#[derive(Debug, PartialEq, Eq)]
enum CutPaste {
    Move,
    /// Every item already sits in the destination.
    SameFolder,
    IntoItself,
    /// The destination is on another server or computer.
    OtherFilesystem {
        from_local: bool,
    },
}

fn cut_paste(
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

fn cut_notice(paste: &CutPaste) -> Option<&'static str> {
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

fn pending_cut(cx: &App) -> Option<&Cut> {
    cx.try_global::<PendingCut>()?.cut.as_ref()
}

/// Forgets the pending cut. Returns whether there was one.
pub(crate) fn clear_cut(cx: &mut App) -> bool {
    if pending_cut(cx).is_none() {
        return false;
    }
    cx.global_mut::<PendingCut>().cut = None;
    dev::log("Finder cut: cleared");
    true
}

/// Forgets a cut from a session that is disconnecting or closed.
pub fn forget_session(session: &Session, cx: &mut App) {
    if pending_cut(cx).is_some_and(
        |cut| matches!(&cut.source, Source::Remote(cut) if cut.same_connection(session)),
    ) {
        clear_cut(cx);
    }
}

/// Forgets a cut whose clipboard text was replaced, for example by a copy in
/// another app while Vela was in the background.
pub fn check_cut(cx: &mut App) {
    if pending_cut(cx).is_some_and(|cut| !cut.alive() || !cut.on_clipboard(cx)) {
        dev::log("Finder cut: superseded by the clipboard");
        clear_cut(cx);
    }
}

pub fn initialize(cx: &mut App) {
    cx.set_global(FinderClipboard::default());
    #[cfg(target_os = "macos")]
    if pasteboard::available() {
        match staging::root() {
            Ok(root) if root.is_dir() => {
                let cutoff = std::time::SystemTime::now();
                let paths = clipboard_paths(cx);
                cx.background_executor()
                    .spawn(async move {
                        if let Err(error) = staging::cleanup_before(&root, &paths, cutoff) {
                            dev::log(format_args!("Finder cache: {error}"));
                        }
                    })
                    .detach();
            }
            Ok(_) => {}
            Err(error) => dev::log(format_args!("Finder cache: {error}")),
        }
    }
    #[cfg(target_os = "linux")]
    {
        let cutoff = std::time::SystemTime::now();
        cx.background_executor()
            .spawn(async move {
                if !pasteboard::available() {
                    return;
                }
                match staging::root() {
                    Ok(root) if root.is_dir() => {
                        let paths = pasteboard::paths();
                        if let Err(error) = staging::cleanup_before(&root, &paths, cutoff) {
                            dev::log(format_args!("Finder cache: {error}"));
                        }
                    }
                    Ok(_) => {}
                    Err(error) => dev::log(format_args!("Finder cache: {error}")),
                }
            })
            .detach();
    }
}

pub fn cancel_copy(cx: &mut App) {
    let clipboard = cx.global_mut::<FinderClipboard>();
    clipboard.pane_copy = None;
    if let Some(request) = clipboard.pending.take() {
        request.cancel();
    }
}

pub fn begin_quit(cx: &mut App) {
    cancel_copy(cx);
    cx.global_mut::<FinderClipboard>().quitting = true;
}

pub fn quit_cleanup(cx: &mut App) -> impl FnOnce() + use<> {
    begin_quit(cx);
    let root = staging::root().ok().filter(|path| path.is_dir());
    let paths = root.as_ref().map_or_else(Vec::new, |_| clipboard_paths(cx));
    let clipboard = cx.global_mut::<FinderClipboard>();
    let active: Vec<_> = clipboard
        .active
        .drain(..)
        .filter_map(|stage| stage.upgrade())
        .collect();
    clipboard.current = None;
    clipboard.drag_directories.clear();
    move || {
        for directory in active {
            if staging::referenced(directory.path(), &paths) {
                directory.keep();
            } else if let Err(error) = directory.remove() {
                dev::log(format_args!("Finder cache: {error}"));
            }
        }
        if let Some(root) = root
            && let Err(error) = staging::cleanup(&root, &paths)
        {
            dev::log(format_args!("Finder cache: {error}"));
        }
    }
}

fn cleanup(cx: &App) {
    if pasteboard::available() {
        let result = staging::root().and_then(|root| {
            if root.is_dir() {
                staging::cleanup(&root, &clipboard_paths(cx))?;
            }
            Ok(())
        });
        if let Err(error) = result {
            dev::log(format_args!("Finder cache: {error}"));
        }
    }
}

pub fn dev_drop_highlight(window: &Window, cx: &mut App) {
    let timer = cx
        .background_executor()
        .timer(std::time::Duration::from_millis(600));
    window
        .spawn(cx, async move |cx| {
            timer.await;
            let _ = cx.update(|window, cx| {
                let size = window.viewport_size();
                let event = gpui::FileDropEvent::Entered {
                    position: gpui::point(size.width * 0.86, size.height * 0.62),
                    paths: ExternalPaths(
                        [PathBuf::from("/vela-dev-drop-preview")]
                            .into_iter()
                            .collect(),
                    ),
                };
                window.dispatch_event(gpui::PlatformInput::FileDrop(event), cx);
            });
            cx.background_executor()
                .timer(std::time::Duration::from_secs(5))
                .await;
            let _ = cx.update(|window, cx| {
                window.dispatch_event(
                    gpui::PlatformInput::FileDrop(gpui::FileDropEvent::Exited),
                    cx,
                );
            });
        })
        .detach();
}

fn clipboard_paths(cx: &App) -> Vec<PathBuf> {
    let urls = pasteboard::paths();
    if !urls.is_empty() {
        return urls;
    }
    cx.read_from_clipboard()
        .into_iter()
        .flat_map(|item| item.entries)
        .filter_map(|entry| match entry {
            ClipboardEntry::ExternalPaths(paths) => Some(paths.0),
            _ => None,
        })
        .flatten()
        .collect()
}

fn local_urls(paths: &[PathBuf]) -> Vec<(PathBuf, bool)> {
    paths
        .iter()
        .map(|path| (path.clone(), path.is_dir()))
        .collect()
}

pub(super) fn external_drop_target(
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

pub(super) fn valid_external_paths(paths: &ExternalPaths) -> bool {
    accepted_paths(paths.paths(), staging::root().ok().as_deref())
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

impl Pane {
    pub(super) fn check_copy_selection(&mut self) {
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

    pub(super) fn finder_copy(&mut self, native: bool, window: &Window, cx: &mut Context<Self>) {
        let paths = self.selected_paths();
        if paths.is_empty() {
            return;
        }
        clear_cut(cx);
        cancel_copy(cx);
        if self.source.side() == Side::Remote {
            let copy = self
                .operations
                .as_ref()
                .and_then(|operations| operations.other.upgrade())
                .filter(|other| other.read(cx).source.side() == Side::Remote)
                .map(|other| PaneCopy {
                    from: cx.entity_id(),
                    to: other.entity_id(),
                    paths: paths.clone(),
                    clipboard_change: pasteboard::change_count(),
                });
            let paired = copy.is_some();
            cx.global_mut::<FinderClipboard>().pane_copy = copy;
            if pasteboard::available() && (native || !paired) {
                self.begin_copy(paths, true, window, cx);
            }
        } else if pasteboard::available() {
            match pasteboard::write(&local_urls(&paths)) {
                Ok(()) => {
                    let clipboard = cx.global_mut::<FinderClipboard>();
                    if clipboard.current.as_ref().is_some_and(|copy| {
                        !staging::referenced(copy.staged.directory.path(), &paths)
                    }) {
                        clipboard.current = None;
                    }
                    cleanup(cx);
                }
                Err(error) => self.finder_error(error.to_string(), cx),
            }
        }
    }

    pub fn dev_copy(&mut self, paths: Vec<PathBuf>, window: &Window, cx: &mut Context<Self>) {
        clear_cut(cx);
        if pasteboard::available() {
            self.begin_copy(paths.into(), false, window, cx);
        }
    }

    fn begin_copy(
        &mut self,
        paths: Arc<[PathBuf]>,
        watch: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let request = Rc::new(Request::default());
        if let Some(previous) = cx
            .global_mut::<FinderClipboard>()
            .pending
            .replace(request.clone())
        {
            previous.cancel();
        }
        if watch {
            self.finder.copy = Some((Rc::downgrade(&request), paths.clone()));
        }
        self.stage(paths, Purpose::Copy, request, window, cx);
    }

    pub(super) fn wire_finder_drag(
        &self,
        element: Stateful<Div>,
        drag: Drag,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let pane = cx.entity().downgrade();
        let resolver = pane.clone();
        element
            .on_drag(drag, move |drag, offset, window, cx| {
                if EXTERNAL_DRAG {
                    let _ = pane.update(cx, |pane, cx| pane.start_drag(drag, window, cx));
                }
                Self::drag_chip(drag, offset, window, cx)
            })
            .when(EXTERNAL_DRAG, |element| {
                // GPUI 0.3.11 offers Copy only for NSDraggingContext::OutsideApplication.
                // Wayland offers Copy | Move via the standard data device;
                // external dragging does not require data-control support.
                element.external_drag_payload(move |drag: &Drag, window, cx| {
                    resolver
                        .update(cx, |pane, cx| pane.finder_drag_payload(drag, window, cx))
                        .ok()
                        .flatten()
                })
            })
    }

    pub(super) fn invalidate_drag_cache(&mut self) {
        if let Some((request, _)) = self.finder.drag.take() {
            request.discard();
        }
        self.finder.ready.clear();
        self.finder.too_large = None;
    }

    /// A drop inside Vela downloads through the transfer queue, so the
    /// speculative staging of the dragged selection is not needed. A stage that
    /// already finished stays cached for the next drag out of the window.
    pub(super) fn cancel_drag_stage(&mut self, paths: &[PathBuf]) {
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

    /// Cancels the staging of a dragged selection that a drop consumed, in
    /// the pane the drag started from.
    pub(super) fn drop_consumed_drag(&mut self, drag: &Drag, cx: &mut Context<Self>) {
        if drag.side != Side::Remote {
            return;
        }
        let paths = drag.paths.shared();
        if drag.pane == cx.entity_id() {
            self.cancel_drag_stage(&paths);
        } else if let Some(source) = self
            .operations
            .as_ref()
            .and_then(|operations| operations.other.upgrade())
            .filter(|other| other.entity_id() == drag.pane)
        {
            source.update(cx, |source, _| source.cancel_drag_stage(&paths));
        }
    }

    pub(super) fn start_drag(&mut self, drag: &Drag, window: &Window, cx: &mut Context<Self>) {
        if drag.side != Side::Remote {
            return;
        }
        let paths = drag.paths.shared();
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
            .is_some_and(|(request, pending)| &paths == pending && !request.cancelled.get())
        {
            return;
        }
        if let Some((previous, _)) = self.finder.drag.take() {
            previous.cancel();
        }
        let request = Rc::new(Request::default());
        self.finder.drag = Some((request.clone(), paths.clone()));
        self.stage(paths, Purpose::Drag, request, window, cx);
    }

    pub(super) fn finder_drag_payload(
        &self,
        drag: &Drag,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<ExternalDragPayload> {
        // GPUI offers Copy | Move on Wayland. Keep original local paths out
        // until Dolphin's modifier/drop behavior is verified to require an
        // explicit move choice; remote drags expose disposable staging only.
        if cfg!(target_os = "linux") && drag.side == Side::Local {
            return None;
        }
        let paths = drag.paths.shared();
        let entries = if drag.side == Side::Local {
            local_urls(&paths)
        } else if let Some(ready) = self.finder.ready.get(&paths) {
            // A native drag can outlive the pane's cached view of this selection.
            let directories = &mut cx.global_mut::<FinderClipboard>().drag_directories;
            if !directories
                .iter()
                .any(|directory| Rc::ptr_eq(directory, &ready.directory))
            {
                directories.push(ready.directory.clone());
            }
            ready.urls.clone()
        } else {
            let too_large = self.finder.too_large.as_ref() == Some(&paths);
            let pending =
                self.finder.drag.as_ref().is_some_and(|(request, pending)| {
                    !request.cancelled.get() && pending == &paths
                });
            dev::log(format_args!(
                "remote drag out: no payload (too_large={too_large}, preparing={pending})"
            ));
            if let Some(operations) = &self.operations {
                match drag_blocker(too_large, pending) {
                    Some(DragBlocker::TooLarge) => operations.transfers.update(cx, |queue, cx| {
                        queue.finder_error(size_limit_message(Handoff::Drag), cx);
                    }),
                    Some(DragBlocker::Preparing) => operations.transfers.update(cx, |queue, cx| {
                        queue.finder_notice("Preparing… try dragging again when ready", window, cx);
                    }),
                    None => {}
                }
            }
            return None;
        };
        dev::log(format_args!(
            "drag out {:?}: {} paths",
            drag.side,
            entries.len()
        ));
        Some(ExternalDragPayload::Files(FileDragPaths::new(entries)))
    }

    /// Cut rows to dim in this pane, when the cut came from the same filesystem.
    pub(super) fn cut_rows(&self, cx: &App) -> Option<Rc<HashSet<PathBuf>>> {
        pending_cut(cx)
            .filter(|cut| cut.source.same_filesystem(&self.source))
            .map(|cut| cut.rows.clone())
    }

    /// Marks the selection to be moved by the next paste on the same filesystem.
    /// The clipboard receives the paths as plain text only, so other apps can
    /// neither move nor copy the files from it.
    pub(super) fn finder_cut(&mut self, cx: &mut Context<Self>) {
        let paths = self.selected_paths();
        if paths.is_empty() {
            return;
        }
        if cx.has_global::<FinderClipboard>() {
            cancel_copy(cx);
        }
        let text = paths
            .iter()
            .map(|path| self.source.path_text(path))
            .collect::<Vec<_>>()
            .join("\n");
        let origin = cx.entity().downgrade();
        let pending = cx.default_global::<PendingCut>();
        pending.generation += 1;
        let token = format!("vela-cut:{}:{}", std::process::id(), pending.generation);
        pending.cut = Some(Cut {
            source: self.source.clone(),
            rows: Rc::new(paths.iter().cloned().collect()),
            paths: paths.clone(),
            origin,
            text: text.clone(),
            token: token.clone(),
        });
        cx.write_to_clipboard(ClipboardItem::new_string_with_metadata(text, token));
        dev::log(format_args!("Finder cut: {} paths", paths.len()));
    }

    /// Clears the cut when these sources are being moved, by paste or drag.
    pub(super) fn cut_moved(&self, sources: &[PathBuf], cx: &mut App) {
        if pending_cut(cx).is_some_and(|cut| {
            cut.source.same_filesystem(&self.source)
                && cut.paths.iter().all(|path| sources.contains(path))
        }) {
            clear_cut(cx);
        }
    }

    /// Drops cut items that a fresh listing shows are gone.
    pub(super) fn prune_cut(&self, cx: &mut App) {
        let Some(cut) = pending_cut(cx).filter(|cut| cut.source.same_filesystem(&self.source))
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
            clear_cut(cx);
        } else if let Some(cut) = &mut cx.global_mut::<PendingCut>().cut {
            cut.rows = Rc::new(remaining.iter().cloned().collect());
            cut.paths = remaining.into();
        }
    }

    /// The folder a paste goes to: the selected folder under the cursor, or the root.
    fn paste_destination(&self) -> PathBuf {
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
    fn paste_cut(&mut self, destination: &Path, window: &Window, cx: &mut Context<Self>) -> bool {
        let Some(cut) = pending_cut(cx) else {
            return false;
        };
        if !cut.alive() || !cut.on_clipboard(cx) {
            dev::log("Finder paste: cut superseded by the clipboard");
            clear_cut(cx);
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
            // Remote peers refresh through FilesChanged; another view's local
            // pane only learns about the move from here.
            also_refresh: (cut.source.side() == Side::Local
                && cut.origin.entity_id() != cx.entity_id())
            .then(|| cut.origin.clone()),
        };
        match paste {
            CutPaste::Move => match self.source {
                Source::Local => self.move_files(move_files, window, cx),
                Source::Remote(_) => cx.emit(move_files),
            },
            CutPaste::SameFolder => {
                clear_cut(cx);
            }
            CutPaste::IntoItself | CutPaste::OtherFilesystem { .. } => {
                if let (Some(notice), Some(operations)) = (cut_notice(&paste), &self.operations) {
                    operations
                        .transfers
                        .update(cx, |queue, cx| queue.finder_notice(notice, window, cx));
                }
            }
        }
        true
    }

    pub fn finder_paste(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.operations.is_none() {
            return;
        }
        let destination = self.paste_destination();
        if self.paste_cut(&destination, window, cx) {
            return;
        }
        let Some(operations) = &self.operations else {
            return;
        };
        let relay = cx
            .global::<FinderClipboard>()
            .pane_copy
            .as_ref()
            .filter(|copy| {
                copy.to == cx.entity_id()
                    && copy.from == operations.other.entity_id()
                    && copy.clipboard_change == pasteboard::change_count()
            });
        if let Some(copy) = relay
            && let Some(other) = operations.other.upgrade()
        {
            dev::log("Finder paste: relay");
            let (origin, direction) = other.read(cx).route_to(self);
            self.enqueue_copy(
                origin,
                direction,
                copy.paths.to_vec(),
                destination,
                window,
                cx,
            );
            return;
        }
        let paths = clipboard_paths(cx);
        if !absolute_paths(&paths) {
            return;
        }
        let target = cx.entity().downgrade();
        if let Source::Remote(session) = &self.source {
            let origin = cx
                .global::<FinderClipboard>()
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
            operations.transfers.update(cx, |queue, cx| {
                queue.enqueue_using(
                    origin,
                    Spec {
                        direction: Direction::Upload,
                        sources: paths,
                        destination,
                    },
                    target,
                    window,
                    cx,
                );
            });
        } else {
            let copied = cx
                .global::<FinderClipboard>()
                .current
                .as_ref()
                .filter(|copy| copy.staged.urls.iter().map(|(path, _)| path).eq(&paths))
                .map(|copy| (copy.session.clone(), copy.staged.sources.clone()));
            operations.transfers.update(cx, |queue, cx| match copied {
                Some((session, sources)) => queue.enqueue_using(
                    TransferOrigin::Session(session),
                    Spec {
                        direction: Direction::Download,
                        sources,
                        destination,
                    },
                    target,
                    window,
                    cx,
                ),
                None => queue.finder_notice("Pasting local files here is unavailable", window, cx),
            });
        }
    }

    pub(super) fn finder_drop(
        &self,
        paths: &ExternalPaths,
        folder: Option<&Path>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if let Source::Remote(session) = &self.source
            && let Some(destination) =
                external_drop_target(true, paths.paths(), self.root(), folder)
        {
            self.enqueue_copy(
                TransferOrigin::Session(session.clone()),
                Direction::Upload,
                paths.paths().to_vec(),
                destination,
                window,
                cx,
            );
        }
    }

    fn finder_error(&self, error: String, cx: &mut Context<Self>) {
        if let Some(operations) = &self.operations {
            operations
                .transfers
                .update(cx, |queue, cx| queue.finder_error(error, cx));
        }
    }

    fn stage(
        &self,
        paths: Arc<[PathBuf]>,
        purpose: Purpose,
        request: Rc<Request>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let (Source::Remote(session), Some(operations)) = (&self.source, &self.operations) else {
            request.cancel();
            return;
        };
        let session = session.clone();
        let queue = operations.transfers.downgrade();
        let clipboard = cx.global_mut::<FinderClipboard>();
        if clipboard.quitting {
            request.cancel();
            return;
        }
        let directory = match staging::root().and_then(|root| staging::create(&root)) {
            Ok(directory) => Rc::new(directory),
            Err(error) => {
                request.cancel();
                self.finder_error(error.to_string(), cx);
                return;
            }
        };
        clipboard
            .active
            .retain(|directory| directory.strong_count() > 0);
        clipboard.active.push(Rc::downgrade(&directory));
        cx.spawn_in(window, async move |pane, cx| {
            let result = async {
                if request.cancelled.get() {
                    return Ok(Stage::Cancelled);
                }
                let job = session
                    .enqueue_staging(
                        paths.to_vec(),
                        directory.path().to_owned(),
                        staging::BYTE_LIMIT,
                    )
                    .await?;
                request.attach(job.cancel.clone());
                let id = job.id;
                if !request.silent.get()
                    && queue
                        .update(cx, |queue, cx| queue.track_stage(&job, purpose, cx))
                        .is_err()
                {
                    request.cancel();
                }
                let mut staged = Staged {
                    directory,
                    urls: Vec::new(),
                    sources: Vec::new(),
                };
                let mut too_large = None;
                while let Ok(event) = job.events.recv().await {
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
                    let hidden =
                        request.silent.get() || (purpose == Purpose::Drag && too_large.is_some());
                    let update = if hidden {
                        queue.update(cx, |queue, cx| queue.discard_stage(id, cx))
                    } else {
                        queue.update_in(cx, |queue, window, cx| {
                            queue.stage_event(id, event, window, cx)
                        })
                    };
                    if update.is_err() {
                        request.cancel();
                    }
                    if let Some(status) = status {
                        if too_large.is_some() {
                            return Ok(Stage::TooLarge);
                        }
                        return match status {
                            Status::Cancelled => Ok(Stage::Cancelled),
                            Status::Completed if !staged.urls.is_empty() => {
                                Ok(Stage::Ready(staged))
                            }
                            _ => Err(prepare_error().into()),
                        };
                    }
                }
                Err("The session ended while preparing the files".into())
            }
            .await;
            let _ = pane.update_in(cx, |pane, window, cx| {
                pane.finish_stage(paths, purpose, &request, session, result, (window, cx));
            });
        })
        .detach();
    }

    fn finish_stage(
        &mut self,
        paths: Arc<[PathBuf]>,
        purpose: Purpose,
        request: &Rc<Request>,
        session: Session,
        result: Result<Stage, Box<dyn std::error::Error>>,
        (window, cx): (&Window, &mut Context<Self>),
    ) {
        self.check_copy_selection();
        let Some(queue) = self
            .operations
            .as_ref()
            .map(|operations| operations.transfers.clone())
        else {
            return;
        };
        if purpose == Purpose::Copy {
            let clipboard = cx.global_mut::<FinderClipboard>();
            if !clipboard
                .pending
                .as_ref()
                .is_some_and(|pending| Rc::ptr_eq(request, pending))
            {
                return;
            }
            clipboard.pending = None;
            self.finder.copy = None;
        } else if self
            .finder
            .drag
            .as_ref()
            .is_some_and(|(pending, _)| Rc::ptr_eq(request, pending))
        {
            self.finder.drag = None;
        } else {
            return;
        }
        if request.cancelled.get() {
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
                    let pane = cx.entity_id();
                    let in_vela = cx
                        .global::<FinderClipboard>()
                        .pane_copy
                        .as_ref()
                        .is_some_and(|copy| copy.from == pane && copy.paths == paths);
                    self.finder_error(size_limit_message(Handoff::Clipboard { in_vela }), cx);
                }
                return;
            }
            Err(error) => {
                self.finder_error(error.to_string(), cx);
                return;
            }
        };
        let message = if purpose == Purpose::Copy {
            if let Err(error) = pasteboard::write(&staged.urls) {
                self.finder_error(error.to_string(), cx);
                return;
            }
            dev::log(format_args!(
                "Finder: clipboard ready ({} paths)",
                staged.urls.len()
            ));
            let pane = cx.entity_id();
            let clipboard = cx.global_mut::<FinderClipboard>();
            if let Some(copy) = &mut clipboard.pane_copy
                && copy.from == pane
                && copy.paths == paths
            {
                copy.clipboard_change = pasteboard::change_count();
            }
            clipboard.current = Some(ClipboardCopy { staged, session });
            cleanup(cx);
            ready_message()
        } else {
            self.finder.ready.insert(paths, staged);
            "Ready to drag"
        };
        queue.update(cx, |queue, cx| queue.finder_notice(message, window, cx));
    }
}

/// Where a selection over the staging limit cannot go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Handoff {
    /// A drag out of the window.
    Drag,
    /// The system clipboard. `in_vela` tells whether pasting in the other pane
    /// still works, which needs a paired remote pane.
    Clipboard { in_vela: bool },
}

fn size_limit_message(handoff: Handoff) -> String {
    let limit = file_metadata::format_size(staging::BYTE_LIMIT);
    match handoff {
        Handoff::Drag => format!(
            "Files over {limit} can't be dragged to other apps. Drag them to the other pane instead."
        ),
        Handoff::Clipboard { in_vela: true } => format!(
            "Files over {limit} can't be pasted into other apps. Paste them in the other pane instead."
        ),
        Handoff::Clipboard { in_vela: false } => format!(
            "Files over {limit} can't be pasted into other apps. Use Copy to Other Pane (F5) instead."
        ),
    }
}

/// Why a drag leaving the window carries no files.
#[derive(Debug, PartialEq, Eq)]
enum DragBlocker {
    TooLarge,
    Preparing,
}

fn drag_blocker(too_large: bool, preparing: bool) -> Option<DragBlocker> {
    if too_large {
        Some(DragBlocker::TooLarge)
    } else if preparing {
        Some(DragBlocker::Preparing)
    } else {
        None
    }
}

fn prepare_error() -> &'static str {
    if cfg!(target_os = "linux") {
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

#[cfg(test)]
#[path = "pane_cut_tests.rs"]
pub(crate) mod cut_tests;

#[cfg(test)]
mod tests {
    use gpui::{Entity, TestAppContext};

    use super::*;

    fn open_pane(cx: &mut TestAppContext) -> Entity<Pane> {
        cx.add_window_view(|_, cx| {
            Pane::new(
                Source::Local,
                PathBuf::from("/"),
                Rc::new(RefCell::new(HashMap::new())),
                Rc::new(Cell::new(false)),
                cx.focus_handle(),
                cx.focus_handle(),
                cx,
            )
        })
        .0
    }

    fn selection(paths: &[&str]) -> Arc<[PathBuf]> {
        paths.iter().map(PathBuf::from).collect()
    }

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
            "Files over 2 GB can't be pasted into other apps. Use Copy to Other Pane (F5) instead."
        );
    }

    #[test]
    fn a_too_large_drag_explains_itself_before_a_pending_one() {
        assert_eq!(drag_blocker(true, true), Some(DragBlocker::TooLarge));
        assert_eq!(drag_blocker(true, false), Some(DragBlocker::TooLarge));
        assert_eq!(drag_blocker(false, true), Some(DragBlocker::Preparing));
        assert_eq!(drag_blocker(false, false), None);
    }

    #[gpui::test]
    fn a_drop_inside_vela_discards_only_the_matching_pending_stage(cx: &mut TestAppContext) {
        let pane = open_pane(cx);
        let paths = selection(&["/a", "/b"]);
        let request = Rc::new(Request::default());
        pane.update(cx, |pane, _| {
            pane.finder.drag = Some((request.clone(), paths.clone()));
            pane.cancel_drag_stage(&[PathBuf::from("/other")]);
            assert!(pane.finder.drag.is_some());
            assert!(!request.cancelled.get());

            pane.cancel_drag_stage(&paths);
            assert!(pane.finder.drag.is_none());
            assert!(request.cancelled.get() && request.silent.get());
        });
    }

    #[gpui::test]
    fn a_drop_inside_vela_keeps_a_finished_stage_for_the_next_drag(cx: &mut TestAppContext) {
        let pane = open_pane(cx);
        let cache = tempfile::tempdir().unwrap();
        let directory = Rc::new(staging::create(&cache.path().join("staging")).unwrap());
        let paths = selection(&["/ready"]);
        pane.update(cx, |pane, _| {
            pane.finder.ready.insert(
                paths.clone(),
                Staged {
                    directory: directory.clone(),
                    urls: vec![(directory.path().join("ready"), false)],
                    sources: vec![PathBuf::from("/ready")],
                },
            );
            pane.cancel_drag_stage(&paths);
            assert!(pane.finder.ready.contains_key(&paths));
        });
    }

    #[gpui::test]
    fn refreshing_discards_the_pending_stage_and_forgets_the_size_limit(cx: &mut TestAppContext) {
        let pane = open_pane(cx);
        let paths = selection(&["/big"]);
        let request = Rc::new(Request::default());
        pane.update(cx, |pane, _| {
            pane.finder.drag = Some((request.clone(), paths.clone()));
            pane.finder.too_large = Some(paths);
            pane.invalidate_drag_cache();
            assert!(pane.finder.drag.is_none() && pane.finder.too_large.is_none());
            assert!(request.cancelled.get() && request.silent.get());
        });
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
}
