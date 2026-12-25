//! One file pane: its state and operations (`view.rs` renders it). Async work
//! runs on worker threads and comes back as `Job`s that find the pane by its
//! id, so a pane replaced in the meantime ignores them. What needs the
//! workspace (transfers, edits, terminals, peers) leaves as `PaneOut`.

use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap},
    io,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use rune::{Key, KeyEvent, TextEdit, Tx};
use vela_core::{EntryKind, Error};

use super::{
    Files, Job,
    drop_target::{self, DropTarget, Target},
    marquee::Marquee,
    menu::{Action, Menu, PermissionsItem, RunState, TerminalHere},
    path_completion as completion,
    rename::{self, InlineRename},
    source::{Side, Source},
    tree::{History, Listing, Navigation, PathSet, Selection, Tree},
};
use crate::{dev, worker::Inbox};

pub type ExpansionMemory = Rc<RefCell<HashMap<PathBuf, PathSet>>>;

#[derive(Default, Clone)]
pub struct PaneMemory {
    pub local: ExpansionMemory,
    pub remote: ExpansionMemory,
}

/// How long after an expansion its rows may still fade in, which covers a slow listing.
pub const FADE_WINDOW: Duration = Duration::from_millis(1500);
pub const ROW_HEIGHT: f32 = 25.;
/// Scroll travel that dismisses the file menu: half a row.
pub const MENU_SCROLL_DISMISS: f32 = 12.5;
/// A cut row's icon fades like a file manager's; its name keeps secondary contrast.
pub const CUT_ICON_OPACITY: f32 = 0.4;
/// Hovering a closed folder this long during a drag opens it.
pub const SPRING_DELAY: Duration = Duration::from_millis(1000);
/// Path suggestions wait for typing to pause.
const COMPLETION_DELAY: Duration = Duration::from_millis(120);

/// Which half of the Files view a pane fills.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Slot {
    Left,
    Right,
}

impl Slot {
    pub fn key(self) -> &'static str {
        match self {
            Self::Left => "pane-left",
            Self::Right => "pane-right",
        }
    }
}

pub struct MoveFiles {
    pub sources: Vec<PathBuf>,
    pub folder: PathBuf,
}

/// What a pane asks of the files view or the workspace.
pub enum PaneOut {
    /// A double click on a file in the local pane.
    OpenLocal(PathBuf),
    /// A double click on a remote file.
    Edit(PathBuf),
    Run {
        directory: String,
        name: String,
        executable: bool,
    },
    /// "Run in External Terminal".
    RunExternal(String),
    /// "Open Terminal Here": a new integrated terminal tab running `command`.
    /// The command that opens a shell in the folder.
    TerminalHere {
        command: String,
        directory: PathBuf,
    },
    /// These folders changed, so other panes that show them refresh.
    Changed(Vec<PathBuf>),
    /// A move within one remote pane, checked against open edits first.
    Move(MoveFiles),
    /// Copy the selection into the other pane (F5).
    CopyToOther,
    /// Copy these paths from the other pane into `destination`.
    CopyFromOther(Vec<PathBuf>, PathBuf),
    /// A transfer through the session's queue.
    Enqueue(super::transfers::TransferOrigin, vela_core::transfer::Spec),
    /// A transient notice in the transfer strip.
    Notice(String),
    Delete(Vec<PathBuf>),
    Permissions,
    SwitchPane,
    /// The menu of where the pane is from.
    OpenSource,
}

pub struct Expansion {
    pub folder: Arc<Path>,
    pub since: Instant,
}

pub struct Pane {
    pub id: u64,
    pub slot: Slot,
    pub source: Source,
    pub server_name: Option<String>,
    /// The saved server this pane shows, for runs, terminals and edits.
    pub server_id: Option<String>,
    pub left: bool,
    /// The menu of the right pane's source is open. The left one's is in
    /// `Workspace::left_menu`.
    pub source_menu: bool,
    pub left_waiting: bool,
    pub tree: Tree,
    pub history: History,
    memory: ExpansionMemory,
    pub input: TextEdit,
    pub path_error: Option<String>,
    completion_text: String,
    completion_composing: bool,
    pub completion_query: Option<completion::Query>,
    completion_cache: HashMap<PathBuf, Vec<(String, bool)>>,
    pub completion_names: Vec<String>,
    pub completion_highlight: Option<usize>,
    completion_generation: u64,
    completion_pending: bool,
    dev_path_pending: bool,
    /// Focus is somewhere inside the pane.
    pub active: bool,
    pub list_focused: bool,
    pub width: f32,
    /// The pane's left edge in window points.
    pub left_x: f32,
    pub list_height: f32,
    pub scroll_y: f32,
    revision: u64,
    pub tree_revision: u64,
    pub location: Option<u64>,
    pub marquee: Option<Marquee>,
    pub marquee_preview: bool,
    pub drop_target: Option<DropTarget>,
    pub spring: Option<(Arc<Path>, Instant)>,
    pub dev_file_drag: Option<(PathBuf, PathBuf)>,
    pub dragging: bool,
    /// That drag is a native one of staged files (`files::native_drag`).
    pub native_drag: bool,
    /// Text the input method is composing over the list, for its filter.
    pub composing: String,
    pub rename: Option<InlineRename>,
    pub menu: Option<Menu>,
    branch_generation: u64,
    branch_revisions: HashMap<Arc<Path>, u64>,
    /// The last folder expanded by the user. Rows below it fade in while this is fresh.
    pub expansion: Option<Expansion>,
    pub finder: super::finder::PaneFinder,
    pub finder_shared: super::finder::SharedFinder,
    /// The other pane's id when it is remote too, so copies relay between them.
    pub other_remote: Option<u64>,
    /// There is no pane on the other side: the server isn't connected.
    pub alone: bool,
    /// An external file drag over the pane: Some(None) for its folder,
    /// Some(Some(folder)) for a folder row.
    pub external_hover: Option<Option<Arc<Path>>>,
    /// Which of the pane's own drop zones (`toolbar`, `header`, `list`) an
    /// external drag is over, while `external_hover` is `Some(None)`.
    pub external_zone: &'static str,
    /// The path field's width, for its suggestions.
    pub path_width: f32,
    pub out: Vec<PaneOut>,
    inbox: Inbox<Job>,
}

impl Pane {
    pub fn new(
        id: u64,
        slot: Slot,
        source: Source,
        root: PathBuf,
        memory: ExpansionMemory,
        inbox: Inbox<Job>,
        finder_shared: super::finder::SharedFinder,
    ) -> Self {
        let expanded = memory.borrow().get(&root).cloned().unwrap_or_default();
        let root_text = source.path_text(&root).into_owned();
        let dev_file_drag = dev::file_drag(match slot {
            Slot::Left => Side::Local,
            Slot::Right => source.side(),
        });
        Self {
            id,
            slot,
            input: TextEdit::new(root_text.as_str()),
            source,
            server_name: None,
            server_id: None,
            left: slot == Slot::Left,
            source_menu: false,
            left_waiting: false,
            tree: Tree::new(root, false, expanded),
            history: History::default(),
            memory,
            path_error: None,
            completion_text: root_text,
            completion_composing: false,
            completion_query: None,
            completion_cache: HashMap::new(),
            completion_names: Vec::new(),
            completion_highlight: None,
            completion_generation: 0,
            completion_pending: false,
            dev_path_pending: true,
            active: false,
            list_focused: false,
            width: 0.,
            left_x: 0.,
            list_height: 0.,
            scroll_y: 0.,
            revision: 0,
            tree_revision: 0,
            location: None,
            marquee: None,
            marquee_preview: false,
            drop_target: None,
            spring: None,
            dev_file_drag,
            dragging: false,
            native_drag: false,
            composing: String::new(),
            rename: None,
            menu: None,
            branch_generation: 0,
            branch_revisions: HashMap::new(),
            expansion: None,
            finder: Default::default(),
            finder_shared,
            other_remote: None,
            alone: false,
            external_hover: None,
            external_zone: "",
            path_width: 0.,
            out: Vec::new(),
            inbox,
        }
    }

    pub fn inbox(&self) -> &Inbox<Job> {
        &self.inbox
    }

    pub fn key(&self) -> &'static str {
        self.slot.key()
    }

    pub fn list_key(&self) -> String {
        format!("{}/list", self.key())
    }

    pub fn path_key(&self) -> String {
        format!("{}/path", self.key())
    }

    pub fn scroll_key(&self) -> String {
        format!("{}/scroll", self.key())
    }

    pub fn row_index(&self, path: &Path) -> Option<usize> {
        self.tree
            .rows
            .iter()
            .position(|row| row.path().as_ref() == path)
    }

    /// The list scrolled to `y`: the selection box follows, and a real
    /// scroll closes the menu.
    pub fn scrolled(&mut self, y: f32, tx: &mut Tx) {
        let delta = (y - self.scroll_y).abs();
        self.scroll_y = y;
        if let Some(menu) = self.menu.as_mut() {
            // A physical two-finger click on a macOS trackpad also scrolls a
            // few pixels as the fingers land, press and lift.
            menu.scrolled += delta;
            if menu.scrolled >= MENU_SCROLL_DISMISS {
                self.dismiss_menu();
                tx.focus(self.list_key(), false);
            }
        }
        if self.marquee.as_ref().is_some_and(|m| m.active) {
            self.move_marquee(self.marquee.as_ref().unwrap().pointer, tx);
        }
    }

    pub fn rename_key(&self) -> String {
        format!("{}/rename", self.key())
    }

    pub fn row_key(&self, path: &Path) -> String {
        format!("{}/row/{}", self.key(), path.display())
    }

    pub fn title(&self) -> &str {
        self.server_name
            .as_deref()
            .unwrap_or_else(|| self.source.label())
    }

    pub fn root(&self) -> &Path {
        &self.tree.root
    }

    pub fn directory(&self) -> &Path {
        &self.tree.root
    }

    pub fn is_remote(&self) -> bool {
        matches!(self.source, Source::Remote(_))
    }

    /// Runs `work` on a worker thread and applies what it returns to this
    /// pane, if it still exists.
    pub fn spawn(
        &self,
        name: &str,
        work: impl FnOnce() -> Box<dyn FnOnce(&mut Pane, &mut Tx) + Send> + Send + 'static,
    ) {
        let id = self.id;
        self.inbox.spawn(name, move || {
            let apply = work();
            Box::new(move |files: &mut Files, tx: &mut Tx| {
                if let Some(pane) = files.pane_mut(id) {
                    apply(pane, tx);
                }
            })
        });
    }

    pub fn start(&mut self, tx: Option<&mut Tx>) {
        if self.is_remote() || self.dev_file_drag.is_some() {
            for path in dev::expanded_paths() {
                let paths: Vec<Arc<Path>> = path
                    .ancestors()
                    .filter(|p| !p.as_os_str().is_empty())
                    .map(|p| self.source.join(&self.tree.root, p).into())
                    .collect();
                self.tree.expanded.extend(paths);
            }
        }
        let root: Arc<Path> = self.tree.root.as_path().into();
        self.tree.begin(root.clone());
        self.load_branch(root);
        self.report_rows();
        let _ = tx;
    }

    fn load_branch(&self, path: Arc<Path>) {
        let source = self.source.clone();
        let revision = self.tree_revision;
        let branch = self.branch_revisions.get(&path).copied();
        self.spawn("list", move || {
            let result = crate::worker::block_on(source.list(&path));
            Box::new(move |pane: &mut Pane, tx: &mut Tx| {
                if pane.tree_revision == revision
                    && pane.branch_revisions.get(&path).copied() == branch
                {
                    pane.tree.finish(path, result);
                    pane.prune_cut();
                    pane.load_expanded();
                    pane.report_rows();
                    if pane.dev_path_pending {
                        pane.dev_path_pending = false;
                        if let Some(text) = dev::path_input() {
                            pane.input = TextEdit::new(text.as_str());
                            let end = pane.input.text.len();
                            pane.input.set_selection(end, end);
                            // Both panes take the text; the remote one lists
                            // last after autoconnect and keeps focus.
                            let remote = matches!(pane.source, Source::Remote(_));
                            if remote || dev::autoconnect().is_none() {
                                pane.input.focused = true;
                                tx.focus(pane.path_key(), false);
                                pane.path_edited(true);
                            }
                        }
                    }
                }
            })
        });
    }

    fn load_expanded(&mut self) {
        for path in self.tree.claim_loads() {
            self.load_branch(path);
        }
    }

    fn remember(&self) {
        let mut memory = self.memory.borrow_mut();
        if self.tree.expanded.is_empty() {
            memory.remove(&self.tree.root);
        } else {
            memory.insert(self.tree.root.clone(), self.tree.expanded.clone());
        }
    }

    /// Remembers the expanded folders in `memory` from now on, with what this
    /// pane knows of them.
    pub fn adopt_memory(&mut self, memory: ExpansionMemory) {
        if !Rc::ptr_eq(&memory, &self.memory) {
            memory.borrow_mut().extend(self.memory.borrow().clone());
            self.memory = memory;
        }
    }

    pub fn target(&self, direction: Navigation) -> Option<PathBuf> {
        self.history
            .target(&self.tree.root, direction)
            .map(Path::to_owned)
    }

    pub fn navigate(&mut self, direction: Navigation, tx: &mut Tx) {
        if let Some(path) = self.target(direction) {
            self.open(path, direction, tx);
        }
    }

    pub fn open(&mut self, path: PathBuf, direction: Navigation, tx: &mut Tx) {
        self.marquee = None;
        self.close_completion(true);
        if path == self.tree.root {
            // An explicit return to the current location supersedes a pending move.
            self.location.take();
            self.path_error = None;
            self.set_path_input();
            tx.focus(self.list_key(), false);
            return;
        }
        let source = self.source.clone();
        let revision = self.next_location();
        self.location = Some(revision);
        self.spawn("open", move || {
            let result = crate::worker::block_on(async {
                let path = source.resolve_parent_components(path).await?;
                let children = source.list(&path).await?;
                Ok::<_, String>((path, children))
            });
            Box::new(move |pane: &mut Pane, tx: &mut Tx| {
                if !pane.finish_location(revision) {
                    return;
                }
                match result {
                    Ok((path, children)) => {
                        if path == pane.tree.root {
                            pane.set_path_input();
                            return;
                        }
                        let previous = pane.tree.root.clone();
                        pane.remember();
                        pane.history.commit(previous, direction);
                        pane.tree_revision += 1;
                        pane.branch_revisions.clear();
                        pane.rename = None;
                        pane.menu = None;
                        let expanded = pane.memory.borrow().get(&path).cloned().unwrap_or_default();
                        let sort = pane.tree.sort;
                        pane.tree = Tree::new(path, pane.tree.show_hidden, expanded);
                        pane.tree.set_sort(sort);
                        pane.check_copy_selection();
                        pane.tree
                            .finish(pane.tree.root.as_path().into(), Ok(children));
                        pane.prune_cut();
                        pane.load_expanded();
                        pane.scroll_y = 0.;
                        tx.scroll_to_instant(pane.scroll_key(), 0., 0.);
                        let input_focused = pane.input.focused;
                        pane.set_path_input();
                        if input_focused {
                            tx.focus(pane.list_key(), false);
                        }
                        pane.report_rows();
                    }
                    Err(error) => {
                        pane.path_error = Some(format!("Couldn't read the folder: {error}"))
                    }
                }
            })
        });
    }

    fn next_location(&mut self) -> u64 {
        self.path_error = None;
        self.revision += 1;
        self.revision
    }

    fn finish_location(&mut self, revision: u64) -> bool {
        if self.location != Some(revision) {
            return false;
        }
        self.location = None;
        true
    }

    pub fn close_completion(&mut self, clear: bool) {
        self.completion_generation += 1;
        self.completion_pending = false;
        self.completion_query = None;
        self.completion_names.clear();
        self.completion_highlight = None;
        if clear {
            self.completion_cache.clear();
        }
    }

    fn filter_completion(&mut self) {
        self.completion_names = self
            .completion_query
            .as_ref()
            .and_then(|query| {
                self.completion_cache
                    .get(&query.parent)
                    .map(|entries| completion::matches(query, entries, self.tree.show_hidden))
            })
            .unwrap_or_default();
        self.completion_highlight = None;
    }

    /// The path field's text or composition changed.
    pub fn path_edited(&mut self, focused: bool) {
        let text = self.input.text.clone();
        let composing = self.input.is_composing();
        if text == self.completion_text && composing == self.completion_composing {
            return;
        }
        self.completion_text = text.clone();
        self.completion_composing = composing;
        if composing || !focused {
            self.close_completion(false);
            return;
        }
        let query = completion::parse(&self.tree.root, &text, self.is_remote());
        let changed =
            self.completion_query.as_ref().map(|q| &q.parent) != query.as_ref().map(|q| &q.parent);
        if changed {
            self.close_completion(false);
        }
        self.completion_query = query;
        self.filter_completion();
        let Some(query) = &self.completion_query else {
            return;
        };
        if self.completion_cache.contains_key(&query.parent) || self.completion_pending {
            return;
        }
        let parent = query.parent.clone();
        let source = self.source.clone();
        let generation = self.completion_generation;
        self.completion_pending = true;
        self.spawn("complete", move || {
            std::thread::sleep(COMPLETION_DELAY);
            let result = crate::worker::block_on(source.list(&parent));
            Box::new(move |pane: &mut Pane, _: &mut Tx| {
                if pane.completion_generation != generation {
                    return;
                }
                pane.completion_pending = false;
                if !pane.input.focused {
                    return;
                }
                // Cache failures too, avoiding repeated requests while editing this parent.
                let entries = result
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|child| {
                        child
                            .entry
                            .name
                            .to_str()
                            .map(|name| (name.to_owned(), child.entry.is_directory()))
                    })
                    .collect();
                pane.completion_cache.insert(parent, entries);
                pane.filter_completion();
                dev::log(format_args!(
                    "Path suggestions: {} rows, anchor {}",
                    pane.completion_names.len(),
                    pane.path_key()
                ));
            })
        });
    }

    /// Tab, or a click on a suggestion. Returns whether it was handled.
    pub fn accept_completion(&mut self, navigate: bool, tx: &mut Tx) -> bool {
        if self.input.is_composing() {
            return false;
        }
        let Some(query) = &self.completion_query else {
            return false;
        };
        let text = if let Some(index) = self.completion_highlight {
            self.completion_names
                .get(index)
                .map(|name| completion::accept(query, name))
        } else {
            completion::complete(query, &self.completion_names)
        };
        if self.completion_names.is_empty() {
            return false;
        }
        if let Some(text) = text {
            self.set_input_text(&text);
            if navigate {
                let path = completion::resolve(&self.tree.root, &text, self.is_remote());
                self.open(path, Navigation::Open, tx);
            } else {
                self.path_edited(true);
            }
        }
        true
    }

    fn set_input_text(&mut self, text: &str) {
        let focused = self.input.focused;
        self.input.replace_text(text);
        let end = self.input.text.len();
        self.input.set_selection(end, end);
        self.input.focused = focused;
    }

    pub fn move_completion(&mut self, down: bool, tx: &mut Tx) -> bool {
        if self.completion_names.is_empty() || self.input.is_composing() {
            return false;
        }
        self.completion_highlight =
            completion::highlight(self.completion_highlight, self.completion_names.len(), down);
        if let Some(index) = self.completion_highlight {
            tx.scroll_into_view_in(
                format!("{}/suggestions", self.key()),
                format!("{}/suggestion/{index}", self.key()),
            );
        }
        true
    }

    pub fn set_path_input(&mut self) {
        self.close_completion(true);
        self.completion_text = self.source.path_text(&self.tree.root).into_owned();
        self.completion_composing = false;
        let text = self.completion_text.clone();
        self.set_input_text(&text);
    }

    pub fn submit_path(&mut self, tx: &mut Tx) -> bool {
        if !self.completion_names.is_empty()
            && self.completion_highlight.is_some()
            && !self.input.is_composing()
        {
            return self.accept_completion(true, tx);
        }
        if self.input.is_composing() {
            return false;
        }
        let text = self.input.text.clone();
        if text.is_empty() {
            self.location.take();
            self.path_error = Some("Enter a path.".into());
            return true;
        }
        let path = if text == self.source.path_text(&self.tree.root) {
            self.tree.root.clone()
        } else {
            completion::resolve(&self.tree.root, &text, self.is_remote())
        };
        self.open(path, Navigation::Open, tx);
        true
    }

    /// Keys in the path field. Returns whether the key was used.
    pub fn path_key_event(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        match event.key {
            Key::Tab if !event.mods.shift => self.accept_completion(false, tx),
            Key::Up => self.move_completion(false, tx),
            Key::Down => self.move_completion(true, tx),
            Key::Escape => {
                if self.completion_names.is_empty() || self.input.is_composing() {
                    false
                } else {
                    self.close_completion(false);
                    true
                }
            }
            Key::Enter => self.submit_path(tx),
            _ => false,
        }
    }

    pub fn path_focus(&mut self, focused: bool) {
        self.input.focused = focused;
        if !focused {
            self.close_completion(true);
        }
    }

    pub fn refresh(&mut self) {
        let source = self.source.clone();
        let expanded = self.tree.expanded.clone();
        let root: Arc<Path> = self.tree.root.as_path().into();
        let revision = self.next_location();
        self.location = Some(revision);
        self.spawn("refresh", move || {
            let mut queue = vec![root];
            let mut listings: Vec<Listing> = Vec::new();
            while !queue.is_empty() {
                let level = source.list_branches(queue.drain(..));
                for (_, result) in &level {
                    if let Ok(children) = result {
                        queue.extend(
                            children
                                .iter()
                                .filter(|child| {
                                    child.entry.is_directory() && expanded.contains(&child.path)
                                })
                                .map(|child| child.path.clone()),
                        );
                    }
                }
                listings.extend(level);
            }
            Box::new(move |pane: &mut Pane, tx: &mut Tx| {
                if pane.finish_location(revision) {
                    if let Err(error) = &listings[0].1 {
                        pane.path_error = Some(format!("Couldn't read the folder: {error}"));
                    } else {
                        pane.tree_revision += 1;
                        pane.branch_revisions.clear();
                        pane.rename = None;
                        pane.menu = None;
                        pane.tree.refresh(listings);
                        pane.prune_cut();
                        pane.invalidate_drag_cache();
                        pane.remember();
                        pane.load_expanded();
                        pane.scroll_to_cursor(tx);
                        pane.report_rows();
                    }
                }
            })
        });
    }

    pub fn report_rows(&self) {
        if dev::logging() {
            dev::log(format_args!(
                "{} frame: {} rows, {} items",
                self.source.label(),
                self.tree.rows.len(),
                self.tree.count
            ));
        }
    }

    /// Scrolls the least needed to show the cursor row. Rows outside the
    /// viewport are not built, so this works from the row height.
    pub fn scroll_to_cursor(&self, tx: &mut Tx) {
        let Some(index) = self.tree.cursor_index() else {
            return;
        };
        let top = index as f32 * ROW_HEIGHT;
        let bottom = top + ROW_HEIGHT;
        let next = if top < self.scroll_y {
            top
        } else if self.list_height > 0. && bottom > self.scroll_y + self.list_height {
            bottom - self.list_height
        } else {
            return;
        };
        tx.scroll_to_instant(self.scroll_key(), 0., next.max(0.));
    }

    pub fn toggle_hidden(&mut self, tx: &mut Tx) {
        self.tree.toggle_hidden();
        self.check_copy_selection();
        self.load_expanded();
        self.scroll_to_cursor(tx);
        self.report_rows();
    }

    pub fn set_expanded(&mut self, path: Arc<Path>, expanded: bool, tx: &mut Tx) {
        self.expand(path, expanded);
        if !self.dragging {
            self.scroll_to_cursor(tx);
        }
    }

    /// A press on a folder's disclosure arrow. Presses can come faster than
    /// frames, so the state is the tree's and not the drawn row's. The list
    /// keeps its scroll, so the arrow stays under the pointer for the next one.
    pub fn toggle_expanded(&mut self, path: Arc<Path>) {
        let folder = self.tree.rows.iter().find(|row| {
            *row.path() == path && row.entry().is_some_and(|entry| entry.is_directory())
        });
        if let Some(expanded) = folder.map(|row| row.expanded) {
            self.expand(path, !expanded);
        }
    }

    fn expand(&mut self, path: Arc<Path>, expanded: bool) {
        // Collapsing is instant. Expanding fades the new rows in.
        self.expansion = expanded.then(|| Expansion {
            folder: path.clone(),
            since: Instant::now(),
        });
        self.tree.set_expanded(path, expanded);
        self.check_copy_selection();
        self.remember();
        self.load_expanded();
        self.report_rows();
    }

    /// Selects a listed item, opening the folders it is in, and focuses the
    /// list. False when it is not in [`Tree::loaded_entries`].
    pub fn reveal(&mut self, path: &Path, tx: &mut Tx) -> bool {
        if !self.tree.reveal(path) {
            return false;
        }
        self.marquee = None;
        self.check_copy_selection();
        self.remember();
        self.load_expanded();
        self.scroll_to_cursor(tx);
        tx.focus(self.list_key(), false);
        true
    }

    pub fn step(&mut self, down: bool, mode: Selection, tx: &mut Tx) {
        self.tree.step(down, mode);
        self.check_copy_selection();
        self.scroll_to_cursor(tx);
    }

    pub fn horizontal(&mut self, right: bool, tx: &mut Tx) {
        let Some(index) = self.tree.cursor_index() else {
            return;
        };
        let row = &self.tree.rows[index];
        if row.entry().is_some_and(|entry| entry.is_directory()) && row.expanded != right {
            self.set_expanded(row.path().clone(), right, tx);
        } else if !right {
            self.tree.select_parent(index);
            self.check_copy_selection();
            self.scroll_to_cursor(tx);
        }
    }

    pub fn open_folder(&mut self, index: usize, tx: &mut Tx) {
        let row = &self.tree.rows[index];
        if row.entry().is_some_and(|entry| entry.is_directory()) {
            self.open(row.path().to_path_buf(), Navigation::Open, tx);
        }
    }

    /// A click on a row: select, and on a double click open it.
    pub fn click_row(&mut self, index: usize, mode: Selection, clicks: u32, tx: &mut Tx) {
        if index >= self.tree.rows.len() {
            return;
        }
        tx.focus(self.list_key(), false);
        self.tree.select(index, mode);
        self.check_copy_selection();
        if clicks == 2 && mode == Selection::Single {
            let row = &self.tree.rows[index];
            if row
                .entry()
                .is_some_and(|entry| entry.kind == EntryKind::File)
            {
                let path = row.path().to_path_buf();
                self.out.push(match self.source {
                    Source::Local => PaneOut::OpenLocal(path),
                    Source::Remote(_) => PaneOut::Edit(path),
                });
            } else {
                self.open_folder(index, tx);
            }
        }
    }

    /// Arrow pointing at the other pane.
    pub fn copy_icon(&self) -> crate::icons::IconName {
        if self.left {
            crate::icons::IconName::ArrowRight
        } else {
            crate::icons::IconName::ArrowLeft
        }
    }

    /// The file list's keys.
    pub fn list_key_event(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        let mods = event.mods;
        let plain = !mods.cmd && !mods.alt && !mods.shift && !mods.ctrl;
        match &event.key {
            Key::Command('c') if !mods.shift => self.finder_copy(true, tx),
            Key::Command('x') if !mods.shift => self.finder_cut(tx),
            Key::Command('v') if !mods.shift => self.finder_paste(tx),
            Key::Command('a') if !mods.shift => {
                self.tree.select_all();
                self.check_copy_selection();
                self.scroll_to_cursor(tx);
            }
            Key::Command('n') if mods.shift => self.new_item(self.tree.root.clone(), true),
            Key::Function(4) if plain => self.finder_copy(false, tx),
            Key::Function(5) if plain => self.out.push(PaneOut::CopyToOther),
            Key::Enter if plain => {
                if self.rename.is_some() {
                    self.commit_rename(tx);
                } else {
                    self.start_selected_rename(tx);
                }
            }
            Key::Escape if plain && self.marquee.is_none() && self.tree.filter().is_some() => {
                self.set_filter("", tx)
            }
            Key::Escape if plain => return self.cancel_marquee(),
            Key::Backspace if cfg!(target_os = "macos") && mods.cmd => self.delete_selected(),
            Key::Delete if !cfg!(target_os = "macos") && plain => self.delete_selected(),
            Key::Up if mods.cmd => return self.pane_key_event(event, tx),
            Key::Down if mods.cmd && !mods.shift => {
                if let Some(index) = self.tree.cursor_index() {
                    self.open_folder(index, tx);
                }
            }
            Key::Up if plain => self.step(false, Selection::Single, tx),
            Key::Down if plain => self.step(true, Selection::Single, tx),
            Key::Up if mods.shift && !mods.cmd && !mods.alt => {
                self.step(false, Selection::Range, tx)
            }
            Key::Down if mods.shift && !mods.cmd && !mods.alt => {
                self.step(true, Selection::Range, tx)
            }
            Key::Right if plain => self.horizontal(true, tx),
            Key::Left if plain => self.horizontal(false, tx),
            _ => return self.pane_key_event(event, tx) || self.filter_key_event(event, tx),
        }
        true
    }

    /// Keys that work anywhere in the pane.
    pub fn pane_key_event(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        let mods = event.mods;
        match &event.key {
            Key::Up if mods.cmd && !mods.shift && !mods.alt => self.navigate(Navigation::Up, tx),
            Key::Command('[') if !mods.shift => self.navigate(Navigation::Back, tx),
            Key::Command(']') if !mods.shift => self.navigate(Navigation::Forward, tx),
            Key::Command('r') if !mods.shift => self.refresh(),
            Key::Command('.' | '>' | ':') if mods.shift => self.toggle_hidden(tx),
            Key::Text(text)
                if mods.alt && !mods.cmd && !mods.ctrl && text.eq_ignore_ascii_case("l") =>
            {
                self.out.push(PaneOut::OpenSource)
            }
            Key::Command('l') if mods.alt && !cfg!(target_os = "macos") => {
                self.out.push(PaneOut::OpenSource)
            }
            // Without another pane Tab goes on through the page, to Connect.
            Key::Tab if !mods.cmd && !mods.alt && !self.alone => self.out.push(PaneOut::SwitchPane),
            Key::Escape if self.menu.is_some() => {
                self.dismiss_menu();
                tx.focus(self.list_key(), false);
            }
            _ => return false,
        }
        true
    }

    pub fn open_menu(&mut self, index: Option<usize>, x: f32, y: f32, tx: &mut Tx) {
        tx.focus(self.list_key(), false);
        let mut folder = self.tree.root.clone();
        let terminal_directory = super::menu::terminal_directory(
            &self.tree.root,
            index.and_then(|index| self.tree.rows.get(index)),
        );
        if let Some(index) = index {
            let row = &self.tree.rows[index];
            if row.entry().is_some_and(|entry| entry.is_directory()) {
                folder = row.path().to_path_buf();
            }
            if !self.tree.selected.contains(row.path()) {
                self.tree.select(index, Selection::Single);
                self.check_copy_selection();
            }
        }
        self.menu = Some(Menu {
            x,
            y,
            folder,
            terminal_directory,
            on_row: index.is_some(),
            scrolled: 0.,
        });
        tx.focus(super::menu::item_key(self.key(), 0), false);
    }

    pub fn dismiss_menu(&mut self) {
        self.menu = None;
    }

    pub fn menu_action(&mut self, action: Action, tx: &mut Tx) {
        let at = self.menu.as_ref().map(|menu| (menu.x, menu.y));
        let (folder, terminal_directory) = self.menu.take().map_or_else(
            || (self.tree.root.clone(), self.tree.root.clone()),
            |menu| (menu.folder, menu.terminal_directory),
        );
        tx.focus(self.list_key(), false);
        match action {
            Action::NewFolder => self.new_item(folder, true),
            Action::NewFile => self.new_item(folder, false),
            Action::Rename => self.start_selected_rename(tx),
            Action::Run => self.run_selected(false),
            Action::RunInExternalTerminal => self.run_selected(true),
            Action::OpenTerminalHere => self.open_terminal_here(&terminal_directory),
            Action::Permissions => {
                if self.permissions_item() == PermissionsItem::Enabled {
                    self.out.push(PaneOut::Permissions);
                }
            }
            Action::Delete => self.delete_selected(),
            Action::Copy => self.out.push(PaneOut::CopyToOther),
            Action::Share => {
                if let Some(at) = at {
                    self.share_selection(at);
                }
            }
            Action::Forward => self.navigate(Navigation::Forward, tx),
            Action::ToggleHidden => self.toggle_hidden(tx),
            Action::Refresh => self.refresh(),
        }
    }

    /// Shows `message` in the banner under the toolbar.
    pub fn report_error(&mut self, message: String) {
        self.path_error = Some(message);
    }

    /// The only selected row when it is a regular file.
    fn selected_file(&self) -> Option<&super::tree::Row> {
        if self.tree.selected.len() != 1 {
            return None;
        }
        let selected = |row: &&super::tree::Row| self.tree.selected.contains(row.path());
        let row = self
            .tree
            .cursor_index()
            .and_then(|index| self.tree.rows.get(index))
            .filter(selected)
            .or_else(|| self.tree.rows.iter().find(selected))?;
        row.entry()
            .is_some_and(|entry| entry.kind == EntryKind::File)
            .then_some(row)
    }

    /// Integrated terminals are SSH sessions, so only remote panes offer one.
    pub fn terminal_here(&self) -> TerminalHere {
        match self.source {
            Source::Local => TerminalHere::Hidden,
            Source::Remote(_) => TerminalHere::Shown,
        }
    }

    /// Remote panes offer "Permissions…" for any selected item that is not a
    /// symbolic link. Chmod is plain SFTP, so every remote session supports it.
    pub fn permissions_item(&self) -> PermissionsItem {
        if !self.is_remote() {
            return PermissionsItem::Hidden;
        }
        let changeable = self.tree.rows.iter().any(|row| {
            self.tree.selected.contains(row.path())
                && row
                    .entry()
                    .is_some_and(|entry| entry.kind != EntryKind::Symlink)
        });
        if changeable {
            PermissionsItem::Enabled
        } else {
            PermissionsItem::Disabled
        }
    }

    fn open_terminal_here(&mut self, directory: &Path) {
        if self.terminal_here() == TerminalHere::Hidden {
            return;
        }
        match terminal_here_command(directory) {
            Ok(command) => self.out.push(PaneOut::TerminalHere {
                command,
                directory: directory.to_owned(),
            }),
            Err(error) => self.report_error(error),
        }
    }

    /// A remote file runs when it has an execute bit or ends with `.sh`.
    pub fn run_state(&self) -> RunState {
        let Some(row) = self.selected_file() else {
            return RunState::Hidden;
        };
        match self.source {
            Source::Local => RunState::Enabled,
            Source::Remote(_) if remote_runnable(row) => RunState::Remote,
            Source::Remote(_) => RunState::Disabled,
        }
    }

    fn run_selected(&mut self, external: bool) {
        if !matches!(self.run_state(), RunState::Enabled | RunState::Remote) {
            return;
        }
        let Some(row) = self.selected_file() else {
            return;
        };
        let path = row.path().to_path_buf();
        let executable = row
            .entry()
            .and_then(|entry| entry.mode)
            .is_some_and(|mode| mode & 0o111 != 0);
        match &self.source {
            Source::Local => self.spawn("run", move || {
                let result = dev::open_default(&path).map_err(|error| error.to_string());
                Box::new(move |pane: &mut Pane, _: &mut Tx| {
                    if let Err(error) = result {
                        pane.report_error(error);
                    }
                })
            }),
            Source::Remote(_) => {
                let (Some(directory), Some(name)) = (
                    path.parent().and_then(vela_core::path::remote_str),
                    path.file_name().and_then(std::ffi::OsStr::to_str),
                ) else {
                    self.report_error("The filename can't be passed to the shell as text.".into());
                    return;
                };
                if !external {
                    self.out.push(PaneOut::Run {
                        directory: directory.into(),
                        name: name.into(),
                        executable,
                    });
                    return;
                }
                match vela_core::run_script_command(&directory, name, executable) {
                    Ok(command) => self.out.push(PaneOut::RunExternal(command)),
                    Err(error) => self.report_error(error.to_string()),
                }
            }
        }
    }

    pub fn start_selected_rename(&mut self, tx: &mut Tx) {
        if self.tree.selected.len() == 1
            && let Some(path) = self.tree.selected.iter().next()
        {
            self.start_rename(path.to_path_buf(), tx);
        }
    }

    fn start_rename(&mut self, path: PathBuf, tx: &mut Tx) {
        if self.row_index(&path).is_none() && self.tree.filter().is_some() {
            // A new item starts with a name the filter doesn't show.
            self.set_filter("", tx);
        }
        let Some(index) = self.row_index(&path) else {
            return;
        };
        let directory = self.tree.rows[index]
            .entry()
            .is_some_and(|entry| entry.kind == EntryKind::Directory);
        self.tree.select(index, Selection::Single);
        self.check_copy_selection();
        self.scroll_to_cursor(tx);
        self.rename = InlineRename::new(path, directory);
        match &mut self.rename {
            Some(rename) => {
                rename.input.focused = true;
                tx.focus_when_shown(self.rename_key(), false);
            }
            None => self.path_error = Some("The name can't be edited as text.".into()),
        }
    }

    pub fn cancel_rename(&mut self, tx: &mut Tx) {
        if self.rename.as_ref().is_some_and(|rename| !rename.busy) {
            self.rename = None;
            tx.focus(self.list_key(), false);
        }
    }

    pub fn commit_rename(&mut self, tx: &mut Tx) {
        let Some(rename) = self.rename.as_mut().filter(|rename| !rename.busy) else {
            return;
        };
        if rename.input.is_composing() {
            return;
        }
        let value = rename.input.text.clone();
        if !rename::validate(&value) {
            rename.error = Some("Invalid name");
            return;
        }
        let from = rename.path.clone();
        let to = self.source.with_file_name(&from, &value);
        if from == to {
            self.cancel_rename(tx);
            return;
        }
        rename.busy = true;
        rename.error = None;
        let source = self.source.clone();
        self.spawn("rename", move || {
            let result = crate::worker::block_on(source.rename(from.clone(), to.clone()));
            Box::new(move |pane: &mut Pane, tx: &mut Tx| {
                if pane
                    .rename
                    .as_ref()
                    .is_some_and(|rename| rename.path == from)
                {
                    match &result {
                        Ok(()) => {
                            pane.rename = None;
                            tx.focus(pane.list_key(), false);
                        }
                        Err(error) => {
                            let rename = pane.rename.as_mut().expect("active rename");
                            rename.busy = false;
                            rename.error = Some(match error {
                                Error::Io(error)
                                    if error.kind() == io::ErrorKind::AlreadyExists =>
                                {
                                    "That name is already in use"
                                }
                                _ => "Couldn't rename the item",
                            });
                        }
                    }
                }
                if result.is_ok()
                    && let Some(parent) = from.parent()
                {
                    pane.refresh_changed([parent.to_owned()], None);
                }
            })
        });
    }

    /// Keys in the inline rename field.
    pub fn rename_key_event(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        match event.key {
            Key::Enter => self.commit_rename(tx),
            Key::Escape => self.cancel_rename(tx),
            _ => return false,
        }
        true
    }

    pub fn new_item(&mut self, parent: PathBuf, directory: bool) {
        let source = self.source.clone();
        let revision = self.tree_revision;
        self.spawn("new-item", move || {
            let result = crate::worker::block_on(async {
                if directory {
                    source.create_folder(parent.clone()).await
                } else {
                    source.create_file(parent.clone()).await
                }
            });
            Box::new(move |pane: &mut Pane, tx: &mut Tx| {
                if pane.tree_revision != revision {
                    return;
                }
                match result {
                    Ok(path) => {
                        if parent != pane.tree.root {
                            pane.set_expanded(parent.as_path().into(), true, tx);
                        }
                        pane.refresh_changed([parent], Some(path));
                    }
                    Err(error) => {
                        let item = if directory { "folder" } else { "file" };
                        pane.path_error = Some(format!("Couldn't create the {item}: {error}"));
                    }
                }
            })
        });
    }

    pub fn delete_selected(&mut self) {
        let paths = self.tree.selected_paths().to_vec();
        if !paths.is_empty() {
            self.out.push(PaneOut::Delete(paths));
        }
    }

    pub fn refresh_changed(
        &mut self,
        paths: impl IntoIterator<Item = PathBuf>,
        rename: Option<PathBuf>,
    ) {
        let paths: Vec<_> = paths.into_iter().collect();
        self.emit_changed(&paths);
        self.refresh_changed_selecting(paths, rename, Vec::new());
    }

    pub fn refresh_peer(&mut self, changed: &[PathBuf]) {
        self.refresh_changed_selecting(changed.iter().cloned(), None, Vec::new());
    }

    fn emit_changed(&mut self, paths: &[PathBuf]) {
        if !paths.is_empty() {
            self.out.push(PaneOut::Changed(paths.to_vec()));
        }
    }

    pub fn refresh_after_move(
        &mut self,
        mut parents: BTreeSet<PathBuf>,
        moved: Vec<(PathBuf, PathBuf)>,
    ) {
        // A replaced folder may have been listed already, including its open descendants.
        parents.extend(
            self.tree
                .expanded
                .iter()
                .filter(|path| moved.iter().any(|(_, dest)| path.starts_with(dest)))
                .map(|path| path.to_path_buf()),
        );
        let parents: Vec<_> = parents.into_iter().collect();
        self.emit_changed(&parents);
        self.refresh_changed_selecting(parents, None, moved);
    }

    fn refresh_changed_selecting(
        &mut self,
        paths: impl IntoIterator<Item = PathBuf>,
        rename: Option<PathBuf>,
        moved: Vec<(PathBuf, PathBuf)>,
    ) {
        self.invalidate_drag_cache();
        let paths: BTreeSet<_> = paths
            .into_iter()
            .filter(|path| self.tree.has_branch(path) || path == &self.tree.root)
            .map(Arc::<Path>::from)
            .collect();
        if paths.is_empty() {
            return;
        }
        self.branch_generation += 1;
        let generation = self.branch_generation;
        for path in &paths {
            self.branch_revisions.insert(path.clone(), generation);
        }
        let source = self.source.clone();
        let revision = self.tree_revision;
        self.spawn("refresh-changed", move || {
            let mut listings = source.list_branches(paths);
            Box::new(move |pane: &mut Pane, tx: &mut Tx| {
                if pane.tree_revision != revision {
                    return;
                }
                listings.retain(|(path, _)| pane.branch_revisions.get(path) == Some(&generation));
                let moved_expansion: Vec<Arc<Path>> = pane
                    .tree
                    .expanded
                    .iter()
                    .filter_map(|path| {
                        moved.iter().find_map(|(from, to)| {
                            path.strip_prefix(from).ok().map(|suffix| {
                                if suffix.as_os_str().is_empty() {
                                    to.as_path().into()
                                } else {
                                    pane.source.join(to, suffix).into()
                                }
                            })
                        })
                    })
                    .collect();
                pane.tree.expanded.extend(moved_expansion);
                pane.tree.refresh_branches(listings);
                pane.prune_cut();
                pane.remember();
                pane.load_expanded();
                if !moved.is_empty() {
                    let root = pane.tree.root.clone();
                    pane.tree.replace_selection(
                        moved
                            .into_iter()
                            .filter_map(|(_, dest)| dest.starts_with(&root).then(|| dest.into()))
                            .collect(),
                    );
                    pane.check_copy_selection();
                }
                if let Some(path) = rename {
                    pane.start_rename(path, tx);
                }
                pane.report_rows();
            })
        });
    }

    /// `VELA_DEV_FILE_STATE`: select the first entry and open a state.
    pub fn dev_state(&mut self, action: &str, tx: &mut Tx) {
        let Some(index) = self.tree.rows.iter().position(|row| row.entry().is_some()) else {
            return;
        };
        self.tree.select(index, Selection::Single);
        self.check_copy_selection();
        tx.focus(self.list_key(), false);
        match action {
            "delete" => self.delete_selected(),
            "rename" => self.start_selected_rename(tx),
            "permissions" | "permissions-advanced" => {
                if self.permissions_item() == PermissionsItem::Enabled {
                    self.out.push(PaneOut::Permissions);
                }
            }
            "permissions-all" => {
                self.tree.select_all();
                self.check_copy_selection();
                if self.permissions_item() == PermissionsItem::Enabled {
                    self.out.push(PaneOut::Permissions);
                }
            }
            "source" => self.out.push(PaneOut::OpenSource),
            _ if action.starts_with("filter-") => self.set_filter(&action["filter-".len()..], tx),
            "menu" => self.open_menu(Some(index), self.left_x + 54., 125., tx),
            _ => {}
        }
    }

    /// Recomputes the drop decoration after the tree changed under a drag,
    /// or for `VELA_DEV_FILE_DRAG` when no drag is active.
    pub fn update_drop_decoration(&mut self) {
        if !self.dragging {
            self.spring = None;
            let Some((source, hover)) = &self.dev_file_drag else {
                self.drop_target = None;
                return;
            };
            let root = self.root().to_owned();
            let source = self.source.join(&root, source);
            if !self
                .tree
                .rows
                .iter()
                .any(|row| row.path().as_ref() == source && row.entry().is_some())
            {
                self.drop_target = None;
                return;
            }
            let hovered = if hover == Path::new(".") {
                None
            } else {
                let path = self.source.join(&root, hover);
                let Some(index) = self
                    .tree
                    .rows
                    .iter()
                    .position(|row| row.path().as_ref() == path)
                else {
                    self.drop_target = None;
                    return;
                };
                Some(index)
            };
            self.drop_target = drop_target::resolve(
                &self.tree.rows,
                &root,
                hovered,
                std::iter::once(source.as_path()),
                true,
            );
        } else if let Some(drop) = &self.drop_target {
            // An asynchronous listing or spring expansion can change the visible block
            // while the pointer is stationary.
            if matches!(drop.target, Target::Folder { .. }) {
                if let Some(row) = self.tree.rows.iter().position(|row| {
                    row.path().as_ref() == drop.folder
                        && row.entry().is_some_and(|entry| entry.is_directory())
                }) {
                    let target = drop_target::folder_target(&self.tree.rows, row);
                    self.drop_target.as_mut().unwrap().target = target;
                } else {
                    self.drop_target = None;
                    self.spring = None;
                }
            } else if drop.folder != self.tree.root {
                self.drop_target = None;
                self.spring = None;
            }
        }
    }

    /// A drag over the list at content height `y` (None when it left).
    pub fn drag_hover(&mut self, y: Option<f32>, paths: &[PathBuf], own: bool) {
        let next = y.and_then(|y| {
            if self.left_waiting {
                return None;
            }
            let index = (y / ROW_HEIGHT).floor();
            let hovered =
                (index >= 0. && (index as usize) < self.tree.rows.len()).then_some(index as usize);
            drop_target::resolve(
                &self.tree.rows,
                self.root(),
                hovered,
                paths.iter().map(PathBuf::as_path),
                own,
            )
        });
        if next == self.drop_target {
            return;
        }
        self.drop_target = next;
        self.spring = None;
        if let Some(DropTarget {
            folder,
            target: Target::Folder {
                expanded: false, ..
            },
        }) = &self.drop_target
        {
            self.spring = Some((folder.as_path().into(), Instant::now()));
        }
    }

    /// Opens a folder hovered long enough during a drag. Returns the time
    /// left otherwise.
    pub fn spring_tick(&mut self, tx: &mut Tx) -> Option<Duration> {
        let (path, since) = self.spring.clone()?;
        let elapsed = since.elapsed();
        if elapsed < SPRING_DELAY {
            return Some(SPRING_DELAY - elapsed);
        }
        self.spring = None;
        if self.dragging
            && self.drop_target.as_ref().is_some_and(|drop| {
                drop.folder == *path
                    && matches!(
                        drop.target,
                        Target::Folder {
                            expanded: false,
                            ..
                        }
                    )
            })
        {
            self.set_expanded(path, true, tx);
        }
        None
    }
}

pub fn remote_runnable(row: &super::tree::Row) -> bool {
    row.entry()
        .is_some_and(|entry| runnable(entry.mode, entry.name.to_str().unwrap_or_default()))
}

/// A file runs on the server when it has any execute bit or ends with `.sh`.
pub fn runnable(mode: Option<u32>, name: &str) -> bool {
    mode.is_some_and(|mode| mode & 0o111 != 0) || name.ends_with(".sh")
}

/// The remote start command for a new terminal in `directory`, as POSIX text.
pub fn terminal_here_command(directory: &Path) -> Result<String, String> {
    let directory = vela_core::path::remote_str(directory)
        .ok_or_else(|| "The folder name can't be passed to the shell as text.".to_owned())?;
    vela_core::terminal_here_command(&directory).map_err(|error| error.to_string())
}

#[cfg(all(test, unix))]
#[path = "pane_tests.rs"]
pub(crate) mod tests;
