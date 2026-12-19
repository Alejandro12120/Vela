use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    collections::HashMap,
    path::{Component, Path, PathBuf},
    rc::Rc,
    sync::{Arc, LazyLock},
    time::{Instant, SystemTime},
};

use gpui::{
    AnyElement, App, BackgroundExecutor, ClickEvent, Context, Div, ElementId, Entity, FocusHandle,
    Focusable, FontFeatures, FontWeight, KeyBinding, MouseButton, MouseDownEvent, Pixels, Render,
    Role, ScrollStrategy, Stateful, Task, UniformListScrollHandle, Window, actions, div,
    prelude::*, px, uniform_list,
};
use vela_core::{
    EntryKind, Error, Session, local,
    settings::{ColumnWidths, FileSort, SortColumn},
};

use crate::{
    components::{dropdown, motion, text_input::TextInput},
    dev,
    drop_target::{self, DropTarget, Target},
    file_metadata,
    icons::{IconName, icon},
    theme::Theme,
    tree::{self, Child, History, Listing, Navigation, PathSet, RowState, Selection, Tree},
};

#[path = "pane_operations.rs"]
mod operations;

#[path = "path_completion.rs"]
mod completion;

#[path = "pane_marquee.rs"]
mod marquee;

#[path = "finder.rs"]
pub mod finder;

use crate::{
    context_menu::{Menu, RunState, Tooltip},
    rename::InlineRename,
};
use operations::Operations;
pub use operations::Side;

actions!(
    file_pane,
    [
        MoveUp,
        MoveDown,
        ExtendUp,
        ExtendDown,
        Expand,
        Collapse,
        OpenFolder,
        Parent,
        Back,
        Forward,
        Refresh,
        ToggleHidden,
        SelectAll,
        SwitchPane,
        OpenLeftSource,
        SubmitPath,
        CompletePath,
        PathUp,
        PathDown,
        DismissPath,
        CopyOther,
        CopyForPane,
        FinderCopy,
        FinderCut,
        FinderPaste,
        StartRename,
        CommitRename,
        CancelRename,
        NewFolder,
        DeleteFiles,
        DismissFileMenu,
        CancelMarquee
    ]
);

pub fn bind_keys(cx: &mut App) {
    use crate::components::modal::{Next, Previous};
    if cfg!(target_os = "macos") {
        cx.bind_keys([
            KeyBinding::new("cmd-c", FinderCopy, Some("FileList")),
            KeyBinding::new("cmd-x", FinderCut, Some("FileList")),
            KeyBinding::new("cmd-v", FinderPaste, Some("FileList")),
        ]);
    } else {
        cx.bind_keys([
            KeyBinding::new("ctrl-c", FinderCopy, Some("FileList")),
            KeyBinding::new("ctrl-x", FinderCut, Some("FileList")),
            KeyBinding::new("ctrl-v", FinderPaste, Some("FileList")),
        ]);
    }
    cx.bind_keys([
        KeyBinding::new("tab", Next, Some("FileMenu")),
        KeyBinding::new("down", Next, Some("FileMenu")),
        KeyBinding::new("shift-tab", Previous, Some("FileMenu")),
        KeyBinding::new("up", Previous, Some("FileMenu")),
        KeyBinding::new("f4", CopyForPane, Some("FileList")),
        KeyBinding::new("f5", CopyOther, Some("FileList")),
        KeyBinding::new("enter", StartRename, Some("FileList")),
        KeyBinding::new("enter", CommitRename, Some("FileRename > TextInput")),
        KeyBinding::new("escape", CancelMarquee, Some("FileList")),
        KeyBinding::new("escape", CancelRename, Some("FileRename > TextInput")),
        KeyBinding::new("escape", DismissFileMenu, Some("FilePane")),
        crate::keybindings::binding(cx, "secondary-shift-n", NewFolder, Some("FileList")),
        crate::keybindings::binding(
            cx,
            crate::keybindings::shortcut("cmd-backspace", "delete"),
            DeleteFiles,
            Some("FileList"),
        ),
        KeyBinding::new("up", MoveUp, Some("FileList")),
        KeyBinding::new("down", MoveDown, Some("FileList")),
        KeyBinding::new("shift-up", ExtendUp, Some("FileList")),
        KeyBinding::new("shift-down", ExtendDown, Some("FileList")),
        KeyBinding::new("right", Expand, Some("FileList")),
        KeyBinding::new("left", Collapse, Some("FileList")),
        crate::keybindings::binding(cx, "secondary-down", OpenFolder, Some("FileList")),
        crate::keybindings::binding(cx, "secondary-up", Parent, Some("FilePane")),
        crate::keybindings::binding(cx, "secondary-[", Back, Some("FilePane")),
        crate::keybindings::binding(cx, "secondary-]", Forward, Some("FilePane")),
        crate::keybindings::binding(cx, "secondary-r", Refresh, Some("FilePane")),
        crate::keybindings::binding(cx, "secondary-shift-.", ToggleHidden, Some("FilePane")),
        crate::keybindings::binding(cx, "secondary-a", SelectAll, Some("FileList")),
        KeyBinding::new("alt-l", OpenLeftSource, Some("FilePane")),
        KeyBinding::new("tab", SwitchPane, Some("FilePane")),
        KeyBinding::new("shift-tab", SwitchPane, Some("FilePane")),
        KeyBinding::new("tab", CompletePath, Some("PathBar > TextInput")),
        KeyBinding::new("up", PathUp, Some("PathBar > TextInput")),
        KeyBinding::new("down", PathDown, Some("PathBar > TextInput")),
        KeyBinding::new("escape", DismissPath, Some("PathBar > TextInput")),
        KeyBinding::new("enter", SubmitPath, Some("PathBar > TextInput")),
    ]);
}

#[derive(Clone)]
pub enum Source {
    Local,
    Remote(Session),
}

impl Source {
    /// Whether both sources reach the same files: this computer, or the same
    /// server connection, whichever pane or view shows it.
    pub(crate) fn same_filesystem(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Local, Self::Local) => true,
            (Self::Remote(a), Self::Remote(b)) => a.same_connection(b),
            _ => false,
        }
    }

    fn label(&self) -> &'static str {
        match self {
            Self::Local => "Local",
            Self::Remote(_) => "Remote",
        }
    }

    /// A path as text for the path bar. Remote paths stay POSIX on Windows.
    pub(crate) fn path_text<'a>(&self, path: &'a Path) -> Cow<'a, str> {
        match self {
            Self::Local => path.to_string_lossy(),
            Self::Remote(_) => vela_core::path::remote_text(path),
        }
    }

    pub(crate) fn with_file_name(&self, path: &Path, name: impl AsRef<std::ffi::OsStr>) -> PathBuf {
        match self {
            Self::Local => path.with_file_name(name),
            Self::Remote(_) => vela_core::path::with_file_name_remote(path, name),
        }
    }

    pub(crate) fn join(&self, base: &Path, name: impl AsRef<Path>) -> PathBuf {
        match self {
            Self::Local => base.join(name),
            Self::Remote(_) => vela_core::path::join_remote(base, name),
        }
    }

    async fn resolve_parent_components(
        &self,
        path: PathBuf,
        executor: &BackgroundExecutor,
    ) -> Result<PathBuf, String> {
        if !path
            .components()
            .any(|component| component == Component::ParentDir)
        {
            return Ok(path);
        }
        // The filesystem decides how ".." traverses a symlink and whether the
        // preceding component exists.
        match self {
            Self::Local => executor
                .spawn(async move { path.canonicalize() })
                .await
                .map_err(|error| error.to_string()),
            Self::Remote(session) => session
                .realpath(path)
                .await
                .map_err(|error| error.to_string()),
        }
    }

    async fn list(&self, path: &Path, executor: &BackgroundExecutor) -> Result<Vec<Child>, String> {
        let start = Instant::now();
        let result = match self {
            Self::Local => {
                let path = path.to_owned();
                executor
                    .spawn(async move {
                        local::list_dir(&path).map(|entries| tree::prepare(&path, entries))
                    })
                    .await
                    .map_err(|error| error.to_string())
            }
            Self::Remote(session) => {
                let delay = dev::remote_delay();
                if !delay.is_zero() {
                    executor.timer(delay).await;
                }
                match session.list_dir(path.to_owned()).await {
                    Ok(entries) => {
                        let path = path.to_owned();
                        Ok(executor
                            .spawn(async move { tree::prepare_remote(&path, entries) })
                            .await)
                    }
                    Err(error) if error.io_kind() == Some(std::io::ErrorKind::PermissionDenied) => {
                        Err("Permission denied".into())
                    }
                    Err(error) if error.io_kind() == Some(std::io::ErrorKind::NotFound) => {
                        Err("Path not found".into())
                    }
                    Err(Error::Sftp(message)) => Err(message),
                    Err(error) => Err(error.to_string()),
                }
            }
        };
        match &result {
            Ok(children) => dev::log(format_args!(
                "{} list: {:.2} ms, {} entries at {}",
                self.label(),
                start.elapsed().as_secs_f64() * 1000.,
                children.len(),
                self.path_text(path)
            )),
            Err(error) => dev::log(format_args!(
                "{} list error: {:.2} ms at {}: {error}",
                self.label(),
                start.elapsed().as_secs_f64() * 1000.,
                self.path_text(path)
            )),
        }
        result.map_err(|error| error.split_whitespace().collect::<Vec<_>>().join(" "))
    }

    async fn list_branches(
        &self,
        paths: impl IntoIterator<Item = Arc<Path>>,
        executor: &BackgroundExecutor,
    ) -> Vec<Listing> {
        const CONCURRENT_LISTINGS: usize = 16;
        let mut paths = paths.into_iter();
        let mut listings = Vec::new();
        loop {
            let tasks: Vec<_> = paths
                .by_ref()
                .take(CONCURRENT_LISTINGS)
                .map(|path| {
                    let source = self.clone();
                    let background = executor.clone();
                    executor.spawn(async move {
                        let result = source.list(&path, &background).await;
                        (path, result)
                    })
                })
                .collect();
            if tasks.is_empty() {
                return listings;
            }
            for task in tasks {
                listings.push(task.await);
            }
        }
    }
}

pub type ExpansionMemory = Rc<RefCell<HashMap<PathBuf, PathSet>>>;

#[derive(Default, Clone)]
pub struct PaneMemory {
    pub local: ExpansionMemory,
    pub remote: ExpansionMemory,
}

struct LocationRequest {
    revision: u64,
    _task: gpui::Task<()>,
}

pub struct EditFile(pub PathBuf);

pub struct MoveFiles {
    pub sources: Vec<PathBuf>,
    pub folder: PathBuf,
    /// Another pane showing the sources, refreshed after the move.
    pub also_refresh: Option<gpui::WeakEntity<Pane>>,
}

impl gpui::EventEmitter<MoveFiles> for Pane {}

pub struct FilesChanged(pub Vec<PathBuf>);

impl gpui::EventEmitter<FilesChanged> for Pane {}

/// A double click on a file in the local pane.
pub struct OpenLocalFile(pub PathBuf);

impl gpui::EventEmitter<OpenLocalFile> for Pane {}

impl gpui::EventEmitter<EditFile> for Pane {}

pub struct RunRemote {
    pub directory: String,
    pub name: String,
    pub executable: bool,
}
impl gpui::EventEmitter<RunRemote> for Pane {}

/// "Open Terminal Here": a new integrated terminal tab running `command`.
pub struct OpenTerminalHere {
    pub command: String,
}
impl gpui::EventEmitter<OpenTerminalHere> for Pane {}

pub struct Pane {
    marquee: Option<marquee::Marquee>,
    suppress_click: bool,
    name_press: bool,
    marquee_bounds: Rc<Cell<gpui::Bounds<Pixels>>>,
    marquee_preview: bool,
    source: Source,
    server_name: Option<String>,
    left_picker: Option<Entity<crate::left_pane::LeftPicker>>,
    left_waiting: bool,
    tree: Tree,
    history: History,
    memory: ExpansionMemory,
    input: Entity<TextInput>,
    path_error: Option<String>,
    completion_text: String,
    completion_composing: bool,
    completion_query: Option<completion::Query>,
    completion_cache: HashMap<PathBuf, Vec<(String, bool)>>,
    completion_names: Vec<String>,
    completion_highlight: Option<usize>,
    completion_generation: u64,
    completion_task: Option<Task<()>>,
    completion_bounds: Rc<Cell<gpui::Bounds<Pixels>>>,
    completion_scroll: gpui::ScrollHandle,
    dev_path_pending: bool,
    focus: FocusHandle,
    list_focus: FocusHandle,
    other_focus: FocusHandle,
    bounds: Rc<Cell<gpui::Bounds<Pixels>>>,
    scroll: UniformListScrollHandle,
    revision: u64,
    tree_revision: u64,
    location: Option<LocationRequest>,
    operations: Option<Operations>,
    drop_target: Option<DropTarget>,
    drop_decoration_state: Option<(bool, u64, u64)>,
    spring: Option<(Arc<Path>, Task<()>)>,
    dev_file_drag: Option<(PathBuf, PathBuf)>,
    finder: finder::PaneFinder,
    rename: Option<InlineRename>,
    menu: Option<Menu>,
    branch_generation: u64,
    branch_revisions: HashMap<Arc<Path>, u64>,
    /// The last folder toggled, so only its chevron turns. Rows drawn later start turned.
    toggled: Option<(Arc<Path>, bool, Instant)>,
    /// The last folder expanded by the user. Rows below it fade in while this is fresh.
    expansion: Option<Expansion>,
    expansions: u64,
}

struct Expansion {
    folder: Arc<Path>,
    generation: u64,
    since: Instant,
}

/// How long after an expansion its rows may still fade in, which covers a slow listing.
const FADE_WINDOW: std::time::Duration = std::time::Duration::from_millis(1500);
const ROW_HEIGHT: Pixels = px(25.);
/// Scroll travel that dismisses the file menu: half a row.
const MENU_SCROLL_DISMISS: Pixels = px(12.5);
/// A cut row's icon fades like a file manager's; its name keeps secondary contrast.
const CUT_ICON_OPACITY: f32 = 0.4;

impl Pane {
    pub fn new(
        source: Source,
        root: PathBuf,
        memory: ExpansionMemory,
        _sidebar: Rc<Cell<bool>>,
        list_focus: FocusHandle,
        other_focus: FocusHandle,
        cx: &mut Context<Self>,
    ) -> Self {
        if !cx.has_global::<crate::file_layout::FileLayout>() {
            cx.set_global(crate::file_layout::FileLayout::default());
        }
        cx.observe_global::<finder::PendingCut>(|_, cx| cx.notify())
            .detach();
        let expanded = memory.borrow().get(&root).cloned().unwrap_or_default();
        let label = match &source {
            Source::Local => "Local Path",
            Source::Remote(_) => "Remote Path",
        };
        let dev_file_drag = dev::file_drag(source.side());
        let root_text = source.path_text(&root).into_owned();
        Self {
            input: cx.new(|cx| TextInput::new(&root_text, label, label, false, cx)),
            source,
            server_name: None,
            left_picker: None,
            left_waiting: false,
            tree: Tree::new(root.clone(), false, expanded),
            history: History::default(),
            memory,
            path_error: None,
            completion_text: root_text,
            completion_composing: false,
            completion_query: None,
            completion_cache: HashMap::new(),
            marquee: None,
            suppress_click: false,
            name_press: false,
            marquee_bounds: Rc::default(),
            marquee_preview: false,
            completion_names: Vec::new(),
            completion_highlight: None,
            completion_generation: 0,
            completion_task: None,
            completion_bounds: Rc::default(),
            completion_scroll: gpui::ScrollHandle::new(),
            dev_path_pending: true,
            focus: cx.focus_handle(),
            list_focus,
            other_focus,
            bounds: Rc::default(),
            scroll: UniformListScrollHandle::new(),
            revision: 0,
            tree_revision: 0,
            location: None,
            operations: None,
            drop_target: None,
            drop_decoration_state: None,
            spring: None,
            dev_file_drag,
            finder: finder::PaneFinder::default(),
            rename: None,
            menu: None,
            branch_generation: 0,
            branch_revisions: HashMap::new(),
            toggled: None,
            expansion: None,
            expansions: 0,
        }
    }

    pub fn set_left_picker(&mut self, picker: Entity<crate::left_pane::LeftPicker>) {
        self.left_picker = Some(picker);
        self.dev_file_drag = dev::file_drag(Side::Local);
        self.drop_decoration_state = None;
    }

    pub fn set_left_waiting(&mut self, waiting: bool, cx: &mut Context<Self>) {
        if self.left_waiting != waiting {
            self.left_waiting = waiting;
            cx.notify();
        }
    }

    pub fn set_server_name(&mut self, name: String) {
        self.server_name = Some(name);
    }

    fn title(&self) -> &str {
        self.server_name
            .as_deref()
            .unwrap_or_else(|| self.source.label())
    }

    pub fn directory(&self) -> &Path {
        self.tree.root.as_ref()
    }

    pub fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(&self.source, Source::Remote(_)) || self.dev_file_drag.is_some() {
            for path in dev::expanded_paths() {
                self.tree.expanded.extend(
                    path.ancestors()
                        .filter(|p| !p.as_os_str().is_empty())
                        .map(|p| self.source.join(&self.tree.root, p).into()),
                );
            }
        }
        cx.on_focus_in(&self.focus, window, |this, _, cx| {
            this.scroll_to_cursor();
            finder::check_cut(cx);
            cx.notify();
        })
        .detach();
        cx.on_focus_out(&self.focus, window, |_, _, _, cx| cx.notify())
            .detach();
        cx.observe_in(&self.input.clone(), window, |this, _, window, cx| {
            this.path_edited(window, cx);
        })
        .detach();
        let input_focus = self.input.read(cx).focus_handle(cx);
        cx.on_blur(&input_focus, window, |this, _, cx| {
            this.close_completion(true);
            cx.notify();
        })
        .detach();
        let root: Arc<Path> = self.tree.root.as_path().into();
        self.tree.begin(root.clone());
        self.load_branch(root, window, cx);
        self.report_rows(window);
        cx.notify();
    }

    fn load_branch(&self, path: Arc<Path>, window: &Window, cx: &mut Context<Self>) {
        let source = self.source.clone();
        let executor = cx.background_executor().clone();
        let revision = self.tree_revision;
        let branch = self.branch_revisions.get(&path).copied();
        cx.spawn_in(window, async move |this, cx| {
            let result = source.list(&path, &executor).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.tree_revision == revision
                    && this.branch_revisions.get(&path).copied() == branch
                {
                    this.tree.finish(path, result);
                    this.prune_cut(cx);
                    this.load_expanded(window, cx);
                    this.report_rows(window);
                    if this.dev_path_pending {
                        this.dev_path_pending = false;
                        if let Some(text) = dev::path_input() {
                            this.input
                                .update(cx, |input, cx| input.set_value(&text, window, cx));
                            this.input.read(cx).focus_handle(cx).focus(window, cx);
                            this.path_edited(window, cx);
                        }
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn load_expanded(&mut self, window: &Window, cx: &mut Context<Self>) {
        for path in self.tree.claim_loads() {
            self.load_branch(path, window, cx);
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

    fn target(&self, direction: Navigation) -> Option<PathBuf> {
        self.history
            .target(&self.tree.root, direction)
            .map(Path::to_owned)
    }

    fn navigate(&mut self, direction: Navigation, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.target(direction) {
            self.open(path, direction, window, cx);
        }
    }

    fn open(
        &mut self,
        path: PathBuf,
        direction: Navigation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marquee = None;
        self.close_completion(true);
        if path == self.tree.root {
            // An explicit return to the current location supersedes a pending move.
            self.location.take();
            self.path_error = None;
            self.set_path_input(window, cx);
            self.list_focus.focus(window, cx);
            cx.notify();
            return;
        }
        let source = self.source.clone();
        let executor = cx.background_executor().clone();
        let revision = self.next_location();
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = async {
                let path = source.resolve_parent_components(path, &executor).await?;
                let children = source.list(&path, &executor).await?;
                Ok::<_, String>((path, children))
            }
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if !this.finish_location(revision) {
                    return;
                }
                match result {
                    Ok((path, children)) => {
                        if path == this.tree.root {
                            this.set_path_input(window, cx);
                            cx.notify();
                            return;
                        }
                        let previous = this.tree.root.clone();
                        this.remember();
                        this.history.commit(previous, direction);
                        this.tree_revision += 1;
                        this.branch_revisions.clear();
                        this.rename = None;
                        this.menu = None;
                        let expanded = this.memory.borrow().get(&path).cloned().unwrap_or_default();
                        this.tree = Tree::new(path, this.tree.show_hidden, expanded);
                        this.check_copy_selection();
                        this.tree
                            .finish(this.tree.root.as_path().into(), Ok(children));
                        this.prune_cut(cx);
                        this.load_expanded(window, cx);
                        this.scroll = UniformListScrollHandle::new();
                        let input_focused = this.input.read(cx).focus_handle(cx).is_focused(window);
                        this.set_path_input(window, cx);
                        if input_focused {
                            this.list_focus.focus(window, cx);
                        }
                        this.report_rows(window);
                    }
                    Err(error) => this.path_error = Some(format!("Couldn't read: {error}")),
                }
                cx.notify();
            });
        });
        self.location = Some(LocationRequest {
            revision,
            _task: task,
        });
        cx.notify();
    }

    fn next_location(&mut self) -> u64 {
        self.path_error = None;
        self.revision += 1;
        self.revision
    }

    fn finish_location(&mut self, revision: u64) -> bool {
        if self
            .location
            .as_ref()
            .is_none_or(|request| request.revision != revision)
        {
            return false;
        }
        self.location.take();
        true
    }

    fn close_completion(&mut self, clear: bool) {
        self.completion_generation += 1;
        self.completion_task = None;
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
        self.completion_scroll
            .set_offset(gpui::point(px(0.), px(0.)));
    }

    fn path_edited(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.input.read(cx);
        let text = input.value().to_owned();
        if text == self.completion_text && input.is_composing() == self.completion_composing {
            return;
        }
        self.completion_text = text.clone();
        self.completion_composing = input.is_composing();
        if input.is_composing() || !input.focus_handle(cx).is_focused(window) {
            self.close_completion(false);
            cx.notify();
            return;
        }
        let query = completion::parse(
            &self.tree.root,
            &text,
            matches!(self.source, Source::Remote(_)),
        );
        let changed =
            self.completion_query.as_ref().map(|q| &q.parent) != query.as_ref().map(|q| &q.parent);
        if changed {
            self.close_completion(false);
        }
        self.completion_query = query;
        self.filter_completion();
        let Some(query) = &self.completion_query else {
            cx.notify();
            return;
        };
        if self.completion_cache.contains_key(&query.parent) || self.completion_task.is_some() {
            cx.notify();
            return;
        }
        let parent = query.parent.clone();
        let source = self.source.clone();
        let executor = cx.background_executor().clone();
        let generation = self.completion_generation;
        self.completion_task = Some(cx.spawn_in(window, async move |this, cx| {
            executor.timer(std::time::Duration::from_millis(120)).await;
            let result = source.list(&parent, &executor).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.completion_generation != generation {
                    return;
                }
                this.completion_task = None;
                if !this.input.read(cx).focus_handle(cx).is_focused(window) {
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
                this.completion_cache.insert(parent, entries);
                this.filter_completion();
                dev::log(format_args!(
                    "Path suggestions: {} rows, anchor {:?}",
                    this.completion_names.len(),
                    this.completion_bounds.get()
                ));
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn accept_completion(&mut self, navigate: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.input.read(cx).is_composing() {
            cx.propagate();
            return;
        }
        let Some(query) = &self.completion_query else {
            cx.propagate();
            return;
        };
        let text = if let Some(index) = self.completion_highlight {
            self.completion_names
                .get(index)
                .map(|name| completion::accept(query, name))
        } else {
            completion::complete(query, &self.completion_names)
        };
        if self.completion_names.is_empty() {
            cx.propagate();
            return;
        }
        cx.stop_propagation();
        if let Some(text) = text {
            self.input
                .update(cx, |input, cx| input.set_value(&text, window, cx));
            if navigate {
                let path = completion::resolve(
                    &self.tree.root,
                    &text,
                    matches!(self.source, Source::Remote(_)),
                );
                self.open(path, Navigation::Open, window, cx);
            } else {
                self.path_edited(window, cx);
            }
        }
    }

    fn move_completion(&mut self, down: bool, cx: &mut Context<Self>) {
        if self.completion_names.is_empty() || self.input.read(cx).is_composing() {
            cx.propagate();
            return;
        }
        cx.stop_propagation();
        self.completion_highlight =
            completion::highlight(self.completion_highlight, self.completion_names.len(), down);
        if let Some(index) = self.completion_highlight {
            self.completion_scroll.scroll_to_item(index);
        }
        cx.notify();
    }

    fn set_path_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_completion(true);
        self.completion_text = self.source.path_text(&self.tree.root).into_owned();
        self.completion_composing = false;
        self.input.update(cx, |input, cx| {
            input.set_value(&self.source.path_text(&self.tree.root), window, cx)
        });
    }

    fn submit_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.completion_names.is_empty()
            && self.completion_highlight.is_some()
            && !self.input.read(cx).is_composing()
        {
            self.accept_completion(true, window, cx);
            return;
        }
        let input = self.input.read(cx);
        if input.is_composing() {
            cx.propagate();
            return;
        }
        let text = input.value();
        if text.is_empty() {
            self.location.take();
            self.path_error = Some("Enter a path.".into());
            cx.notify();
            return;
        }
        let path = if text == self.source.path_text(&self.tree.root) {
            self.tree.root.clone()
        } else {
            completion::resolve(
                &self.tree.root,
                text,
                matches!(self.source, Source::Remote(_)),
            )
        };
        self.open(path, Navigation::Open, window, cx);
    }

    pub(crate) fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let source = self.source.clone();
        let executor = cx.background_executor().clone();
        let expanded = self.tree.expanded.clone();
        let root: Arc<Path> = self.tree.root.as_path().into();
        let revision = self.next_location();
        let task = cx.spawn_in(window, async move |this, cx| {
            let mut queue = vec![root];
            let mut listings: Vec<Listing> = Vec::new();
            while !queue.is_empty() {
                let level = source.list_branches(queue.drain(..), &executor).await;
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
            let _ = this.update_in(cx, |this, window, cx| {
                if this.finish_location(revision) {
                    if let Err(error) = &listings[0].1 {
                        this.path_error = Some(format!("Couldn't read: {error}"));
                    } else {
                        this.tree_revision += 1;
                        this.branch_revisions.clear();
                        this.rename = None;
                        this.menu = None;
                        this.tree.refresh(listings);
                        this.prune_cut(cx);
                        this.invalidate_drag_cache();
                        this.remember();
                        this.load_expanded(window, cx);
                        this.scroll_to_cursor();
                        this.report_rows(window);
                    }
                    cx.notify();
                }
            });
        });
        self.location = Some(LocationRequest {
            revision,
            _task: task,
        });
        cx.notify();
    }

    fn report_rows(&self, window: &Window) {
        if dev::logging() {
            let rows = self.tree.rows.len();
            let count = self.tree.count;
            let label = self.source.label();
            window.on_next_frame(move |_, _| {
                dev::log(format_args!("{label} frame: {rows} rows, {count} items"))
            });
        }
    }

    fn scroll_to_cursor(&self) {
        if let Some(index) = self.tree.cursor_index() {
            self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        }
    }

    fn toggle_hidden(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tree.toggle_hidden();
        self.check_copy_selection();
        self.load_expanded(window, cx);
        self.scroll_to_cursor();
        self.report_rows(window);
        cx.notify();
    }

    fn set_expanded(
        &mut self,
        path: Arc<Path>,
        expanded: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.toggled = Some((path.clone(), expanded, Instant::now()));
        self.expansions += 1;
        // Collapsing is instant. Expanding fades the new rows in.
        self.expansion = expanded.then(|| Expansion {
            folder: path.clone(),
            generation: self.expansions,
            since: Instant::now(),
        });
        self.tree.set_expanded(path, expanded);
        self.check_copy_selection();
        self.remember();
        self.load_expanded(window, cx);
        if !cx.has_active_drag() {
            self.scroll_to_cursor();
        }
        self.report_rows(window);
        cx.notify();
    }

    fn step(&mut self, down: bool, mode: Selection, cx: &mut Context<Self>) {
        self.tree.step(down, mode);
        self.check_copy_selection();
        self.scroll_to_cursor();
        cx.notify();
    }

    fn horizontal(&mut self, right: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.tree.cursor_index() else {
            return;
        };
        let row = &self.tree.rows[index];
        if row.entry().is_some_and(|entry| entry.is_directory()) && row.expanded != right {
            self.set_expanded(row.path().clone(), right, window, cx);
        } else if !right {
            self.tree.select_parent(index);
            self.check_copy_selection();
            self.scroll_to_cursor();
            cx.notify();
        }
    }

    fn open_folder(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let row = &self.tree.rows[index];
        if row.entry().is_some_and(|entry| entry.is_directory()) {
            self.open(row.path().to_path_buf(), Navigation::Open, window, cx);
        }
    }

    /// Arrow pointing at the other pane.
    fn copy_icon(&self) -> IconName {
        if self.left_picker.is_some() {
            IconName::ArrowRight
        } else {
            IconName::ArrowLeft
        }
    }

    fn toolbar(&self, theme: Theme, window: &Window, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(theme.border)
            .child(
                icon_button(
                    "back",
                    "Back",
                    IconName::Back,
                    self.target(Navigation::Back).is_some(),
                    theme,
                )
                .tooltip(crate::context_menu::tooltip(format!(
                    "Back · {}",
                    crate::keybindings::shortcut("⌘[", "Ctrl+[")
                )))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.list_focus.focus(window, cx);
                    this.navigate(Navigation::Back, window, cx);
                })),
            )
            .child(
                icon_button(
                    "forward",
                    "Forward",
                    IconName::Forward,
                    self.target(Navigation::Forward).is_some(),
                    theme,
                )
                .tooltip(crate::context_menu::tooltip(format!(
                    "Forward · {}",
                    crate::keybindings::shortcut("⌘]", "Ctrl+]")
                )))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.list_focus.focus(window, cx);
                    this.navigate(Navigation::Forward, window, cx);
                })),
            )
            .child(
                icon_button(
                    "up",
                    "Enclosing Folder",
                    IconName::Up,
                    self.target(Navigation::Up).is_some(),
                    theme,
                )
                .tooltip(crate::context_menu::tooltip(format!(
                    "Enclosing Folder · {}",
                    crate::keybindings::shortcut("⌘↑", "Ctrl+↑")
                )))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.list_focus.focus(window, cx);
                    this.navigate(Navigation::Up, window, cx);
                })),
            )
            .child(
                div()
                    .key_context("PathBar")
                    .relative()
                    .child({
                        let bounds = self.completion_bounds.clone();
                        gpui::canvas(move |rect, _, _| bounds.set(rect), |_, _, _, _| {})
                            .absolute()
                            .inset_0()
                    })
                    .when(!self.completion_names.is_empty(), |bar| {
                        let bounds = self.completion_bounds.get();
                        let height = dropdown::menu_height(self.completion_names.len().min(8), 0);
                        let viewport =
                            gpui::Bounds::new(gpui::point(px(0.), px(0.)), window.viewport_size());
                        if dropdown::place(bounds, viewport, height)
                            != Some(dropdown::Placement::Below)
                        {
                            return bar;
                        }
                        let panel = dropdown::dropdown_panel("path-suggestions", theme)
                            .min_w_0()
                            .w(bounds.size.width)
                            .max_h(height)
                            .track_scroll(&self.completion_scroll)
                            .children(self.completion_names.iter().enumerate().map(
                                |(index, name)| {
                                    dropdown::dropdown_item(
                                        ("path-suggestion", index),
                                        name.clone(),
                                        false,
                                        &cx.focus_handle(),
                                        theme,
                                    )
                                    .tab_stop(false)
                                    .flex_none()
                                    .when(self.completion_highlight == Some(index), |row| {
                                        row.bg(theme.selection)
                                    })
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, window, cx| {
                                            window.prevent_default();
                                            cx.stop_propagation();
                                            this.completion_highlight = Some(index);
                                            this.accept_completion(false, window, cx);
                                        }),
                                    )
                                },
                            ));
                        bar.child(
                            gpui::deferred(
                                div()
                                    .absolute()
                                    .left_0()
                                    .min_w_full()
                                    .top(bounds.size.height + px(dropdown::GAP))
                                    .child(panel),
                            )
                            .with_priority(2),
                        )
                    })
                    .flex_1()
                    .min_w_0()
                    .child(self.input.clone()),
            )
            .child(
                icon_button(
                    "copy-other",
                    "Copy to Other Pane (F5)",
                    self.copy_icon(),
                    !self.tree.selected.is_empty(),
                    theme,
                )
                .tab_index(0)
                .tab_stop(!self.tree.selected.is_empty())
                .focus(move |style| style.bg(theme.selection))
                .tooltip(|_, cx| cx.new(|_| Tooltip("Copy to Other Pane · F5".into())).into())
                .on_click(cx.listener(|this, _, window, cx| {
                    this.list_focus.focus(window, cx);
                    this.copy_to_other(window, cx);
                })),
            )
            .child(
                icon_button("refresh", "Refresh", IconName::Refresh, true, theme)
                    .tooltip(crate::context_menu::tooltip(format!(
                        "Refresh · {}",
                        crate::keybindings::shortcut("⌘R", "Ctrl+R")
                    )))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.list_focus.focus(window, cx);
                        this.refresh(window, cx);
                    })),
            )
            .child(
                icon_button(
                    "hidden",
                    if self.tree.show_hidden {
                        "Hide Hidden Files"
                    } else {
                        "Show Hidden Files"
                    },
                    if self.tree.show_hidden {
                        IconName::Eye
                    } else {
                        IconName::EyeOff
                    },
                    true,
                    theme,
                )
                .tooltip(crate::context_menu::tooltip(format!(
                    "{} · {}",
                    if self.tree.show_hidden {
                        "Hide Hidden Files"
                    } else {
                        "Show Hidden Files"
                    },
                    crate::keybindings::shortcut("⌘⇧.", "Ctrl+⇧.")
                )))
                .when(self.tree.show_hidden, |button| {
                    button.bg(theme.text_selection)
                })
                .on_click(cx.listener(|this, _, window, cx| {
                    this.list_focus.focus(window, cx);
                    this.toggle_hidden(window, cx);
                })),
            )
    }

    /// A row, fading in when it appeared because the user expanded a folder.
    fn row_with_fade(&self, index: usize, style: &RowStyle, cx: &Context<Self>) -> AnyElement {
        let row = self.row(index, style, cx);
        if matches!(&self.drop_target, Some(DropTarget { target: Target::Folder { block, .. }, .. }) if block.contains(&index))
        {
            // Border slices must remain opaque while a spring-loaded branch appears.
            return row.into_any_element();
        }
        let path = self.tree.rows[index].path();
        match &self.expansion {
            Some(expansion)
                if expansion.since.elapsed() < FADE_WINDOW
                    && path.starts_with(&expansion.folder)
                    && **path != *expansion.folder =>
            {
                motion::fade(
                    row,
                    (
                        ElementId::Path(path.clone()),
                        format!("fade-{}", expansion.generation),
                    ),
                    motion::FAST,
                )
                .into_any_element()
            }
            _ => row.into_any_element(),
        }
    }

    fn row(&self, index: usize, style: &RowStyle, cx: &Context<Self>) -> Stateful<Div> {
        let RowStyle {
            theme,
            columns,
            active,
            now,
            ..
        } = *style;
        let row = &self.tree.rows[index];
        let offset = px(row.depth.min(9) as f32 * 14.);
        let base = row_layout().relative().text_color(theme.text);
        let (decoration, target_folder) = match self.drop_target.as_ref().map(|drop| &drop.target) {
            Some(Target::Folder {
                row,
                block,
                expanded,
            }) if block.contains(&index) => {
                let accent = theme.accent;
                let block_slice = div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(2.))
                    .right(px(2.))
                    .border_color(accent)
                    .border_x_2()
                    .when(*expanded, |slice| slice.bg(accent.opacity(0.2)))
                    .when(index == *block.start(), |slice| {
                        slice.border_t_2().rounded_t(px(6.))
                    })
                    .when(index == *block.end(), |slice| {
                        slice.border_b_2().rounded_b(px(6.))
                    });
                (Some(block_slice), index == *row)
            }
            _ => (None, false),
        };
        let RowState::Entry(child) = &row.state else {
            let (text, color) = match &row.state {
                RowState::Loading(_) => ("Loading…".into(), theme.secondary_text),
                RowState::Error(_, error) => (format!("Couldn't read: {error}"), theme.danger),
                RowState::Entry(_) => unreachable!(),
            };
            let inset = if columns.size { 18. } else { 4. };
            return base
                .id(ElementId::named_usize("status", index))
                .children(decoration)
                .child(
                    div()
                        .min_w_0()
                        .pl(offset + px(inset))
                        .truncate()
                        .text_size(px(12.))
                        .text_color(color)
                        .child(text),
                );
        };

        let entry = &child.entry;
        let expanded = row.expanded;
        let expandable = entry.is_directory();
        let selected = self.tree.selected.contains(row.path());
        let cut = style
            .cut
            .as_ref()
            .is_some_and(|cut| cut.contains(row.path().as_ref()));
        let path = row.path().clone();
        let name = child.display_name.clone();
        let file_icon = match entry.kind {
            EntryKind::Directory if expanded || target_folder => IconName::FolderOpen,
            EntryKind::Directory => IconName::Folder,
            EntryKind::Symlink => IconName::Symlink,
            _ if child.is_text => IconName::FileText,
            _ => IconName::File,
        };
        let disclosure = div().w(px(18.)).h_full().flex_none().flex().items_center();
        let disclosure = if expandable {
            disclosure
                .id("disclose")
                .role(Role::Button)
                .aria_label(if expanded { "Collapse" } else { "Expand" })
                .aria_expanded(expanded)
                .cursor_pointer()
                // The arrow is a button, not blank space: its press must not arm a
                // marquee (its click also stops propagation before the list's mouse-up).
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| this.name_press = true),
                )
                .child(motion::chevron(
                    icon(IconName::ChevronRight)
                        .size(px(14.))
                        .text_color(theme.secondary_text),
                    (ElementId::Path(row.path().clone()), "chevron"),
                    expanded,
                    self.toggled.as_ref().is_some_and(|(toggled, state, at)| {
                        toggled == row.path()
                            && *state == expanded
                            && at.elapsed() < motion::FAST * 2
                    }),
                ))
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    this.list_focus.focus(window, cx);
                    if event.click_count() == 1 {
                        this.set_expanded(path.clone(), !expanded, window, cx);
                    }
                }))
                .into_any_element()
        } else {
            disclosure.into_any_element()
        };
        let editing = self
            .rename
            .as_ref()
            .filter(|rename| rename.path == row.path().as_ref());
        let drag = if editing.is_none() {
            self.drag(row.path(), &name, file_icon, cx.entity_id())
        } else {
            None
        };
        // A selected row drags the selection from anywhere on it, as in Finder.
        // Unselected rows keep the drag on the icon and name, so their blank
        // space can start a selection box.
        let row_handle = selected && editing.is_none();
        let (row_drag, name_drag) = if row_handle {
            (drag, None)
        } else {
            (None, drag)
        };
        let element = base
            .id(ElementId::Path(row.path().clone()))
            .role(Role::TreeItem)
            .aria_label(name.clone())
            .aria_level(row.depth + 1)
            .aria_selected(selected)
            .when(expandable, |row| row.aria_expanded(expanded))
            .when(selected, |row| {
                if active {
                    row.bg(theme.text_selection)
                } else {
                    row.bg(theme.selection)
                }
            })
            .when(!selected, |row| {
                row.hover(move |style| style.bg(theme.hover))
            })
            .children(decoration)
            .when(target_folder, |row| {
                row.child(
                    div()
                        .absolute()
                        .left(px(4.))
                        .right(px(4.))
                        .top(px(2.))
                        .bottom(px(2.))
                        .rounded(px(6.))
                        .bg(theme.text_selection),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .pl(offset)
                    .child(disclosure)
                    .child(
                        div()
                            .id("name-handle")
                            .flex()
                            .items_center()
                            .min_w(px(64.))
                            .max_w_full()
                            .when(editing.is_some(), |cell| cell.flex_1())
                            .h_full()
                            .on_mouse_down(
                                MouseButton::Left,
                                // Let the press reach the row's click handler, but keep
                                // the list from starting a marquee for it.
                                cx.listener(|this, _, _, _| this.name_press = true),
                            )
                            .child(
                                icon(file_icon)
                                    .text_color(theme.secondary_text)
                                    .when(cut, |icon| icon.opacity(CUT_ICON_OPACITY)),
                            )
                            .child(
                                div()
                                    .ml_1()
                                    .min_w_0()
                                    .when(cut, |cell| cell.text_color(theme.secondary_text))
                                    .when_some(editing, |cell, edit| {
                                        cell.flex_1()
                                            .key_context("FileRename")
                                            .child(edit.input.clone())
                                    })
                                    .when(editing.is_none(), |cell| cell.truncate().child(name)),
                            )
                            .when_some(name_drag, |element, drag| {
                                self.wire_finder_drag(element, drag, cx)
                            }),
                    ),
            )
            .when(editing.is_none(), |element| {
                element.children(columns.metadata(child, now, theme))
            })
            .when_some(editing.and_then(|edit| edit.error), |element, error| {
                element.child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme.danger)
                        .truncate()
                        .child(error),
                )
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_menu(Some(index), event.position, window, cx);
                }),
            )
            .when(editing.is_none(), |element| {
                element.on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if this.suppress_click {
                        return;
                    }
                    this.list_focus.focus(window, cx);
                    let modifiers = event.modifiers();
                    let mode = if modifiers.shift {
                        Selection::Range
                    } else if modifiers.secondary(cx) {
                        Selection::Toggle
                    } else {
                        Selection::Single
                    };
                    this.tree.select(index, mode);
                    this.check_copy_selection();
                    if event.click_count() == 2 && !modifiers.modified() {
                        let row = &this.tree.rows[index];
                        if row
                            .entry()
                            .is_some_and(|entry| entry.kind == EntryKind::File)
                        {
                            let path = row.path().to_path_buf();
                            match this.source {
                                Source::Local => cx.emit(OpenLocalFile(path)),
                                Source::Remote(_) => cx.emit(EditFile(path)),
                            }
                        } else {
                            this.open_folder(index, window, cx);
                        }
                    }
                    cx.notify();
                }))
            })
            .when(row_handle, |element| {
                element.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| this.name_press = true),
                )
            })
            .when_some(row_drag, |element, drag| {
                self.wire_finder_drag(element, drag, cx)
            });
        if expandable {
            self.external_drop_zone(element, Some(row.path().clone()), theme, cx)
        } else {
            element
        }
    }

    #[cfg(test)]
    fn drop_rows(&self) -> impl AsRef<[tree::Row]> + '_ {
        &self.tree.rows
    }

    fn update_drop_decoration(&mut self, active_drag: bool) {
        let state = (active_drag, self.tree_revision, self.tree.version);
        if self.drop_decoration_state.replace(state) == Some(state) {
            return;
        }
        if !active_drag {
            self.drop_target = None;
            self.spring = None;
            let Some((source, hover)) = &self.dev_file_drag else {
                return;
            };
            let root = self.root();
            let source = self.source.join(root, source);
            if !self
                .tree
                .rows
                .iter()
                .any(|row| row.path().as_ref() == source && row.entry().is_some())
            {
                return;
            }
            let hovered = if hover == Path::new(".") {
                None
            } else {
                let path = self.source.join(root, hover);
                let Some(index) = self
                    .tree
                    .rows
                    .iter()
                    .position(|row| row.path().as_ref() == path)
                else {
                    return;
                };
                Some(index)
            };
            self.drop_target = drop_target::resolve(
                &self.tree.rows,
                root,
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
}

impl Pane {
    fn footer(&self, theme: Theme, active: bool) -> Div {
        let count = self.tree.count;
        let selected = self.tree.selected.len();
        div()
            .h(px(28.))
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .when(theme.glassy, |footer| footer.bg(theme.content(theme.panel)))
            .border_t_1()
            .border_color(if active { theme.accent } else { theme.border })
            .text_size(px(12.))
            .text_color(theme.secondary_text)
            .when_some(self.left_picker.clone(), |footer, picker| {
                footer.child(picker)
            })
            .when(self.left_picker.is_none(), |footer| {
                footer.child(div().font_weight(FontWeight::MEDIUM).child("Remote"))
            })
            .when(!self.left_waiting, |footer| {
                footer
                    .child(div().truncate().child(match (count, selected) {
                        (1, 0) => "1 item".into(),
                        (_, 0) => format!("{count} items"),
                        (1, 1) => "1 item · 1 selected".into(),
                        (_, 1) => format!("{count} items · 1 selected"),
                        _ => format!("{count} items · {selected} selected"),
                    }))
                    .when(self.location.is_some(), |footer| footer.child("· Loading…"))
            })
    }
}

impl Render for Pane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.input.read(cx).focus_handle(cx).is_focused(window)
            && (self.completion_query.is_some() || !self.completion_cache.is_empty())
        {
            self.close_completion(true);
        }
        self.update_drop_decoration(cx.has_active_drag());
        self.check_copy_selection();
        let theme = Theme::current(window, cx);
        let active = self.focus.contains_focused(window, cx);
        if self.left_waiting {
            return div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .track_focus(&self.focus)
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(motion::spin(
                            icon(IconName::Spinner).text_color(theme.secondary_text),
                            "left-connecting",
                        )),
                )
                .child(self.footer(theme, active))
                .into_any_element();
        }
        let left = self.left_picker.is_some();
        let preferences = cx.global::<crate::file_layout::FileLayout>().pane(left);
        self.tree.set_sort(preferences.sort);
        let mut columns = Columns::for_width(
            self.bounds.get().size.width,
            preferences.widths,
            matches!(self.source, Source::Remote(_)),
        );
        let layout = cx.global_mut::<crate::file_layout::FileLayout>();
        if let Some([size, modified, permissions, owner]) = layout.visible_columns(left) {
            columns.size = size;
            columns.modified = modified;
            columns.permissions = permissions;
            columns.owner = owner;
        }
        let used = if columns.size {
            columns.widths.size + 8.
        } else {
            0.
        } + if columns.modified {
            columns.widths.modified + 8.
        } else {
            0.
        } + if columns.permissions {
            columns.widths.permissions + 8.
        } else {
            0.
        } + if columns.owner {
            columns.widths.owner + 8.
        } else {
            0.
        };
        layout.columns[left as usize] = (
            [
                columns.size,
                columns.modified,
                columns.permissions,
                columns.owner,
            ],
            (f32::from(self.bounds.get().size.width) - 174. - used).max(0.),
        );
        let bounds = self.bounds.clone();
        let pane = cx.weak_entity();
        let entity = cx.entity();
        let style = RowStyle {
            theme,
            columns,
            active,
            now: SystemTime::now().into(),
            cut: self.cut_rows(cx),
        };
        let list = uniform_list("rows", self.tree.rows.len(), move |range, _, cx| {
            entity.update(cx, |this, cx| {
                range
                    .map(|index| this.row_with_fade(index, &style, cx))
                    .collect()
            })
        })
        .flex_1()
        .min_h_0()
        .w_full()
        .track_scroll(&self.scroll)
        .when(self.menu.is_some(), |list| {
            list.on_scroll(cx.listener(|this, event: &gpui::ScrollEvent, window, cx| {
                // A physical two-finger click on a macOS trackpad also emits
                // scroll events as the fingers land, press and lift, some with
                // a few pixels of jitter. Only an actual scroll dismisses.
                let delta = event.delta.pixel_delta(window.line_height());
                let Some(menu) = this.menu.as_mut() else {
                    return;
                };
                menu.scrolled += delta.x.abs() + delta.y.abs();
                if menu.scrolled < MENU_SCROLL_DISMISS {
                    return;
                }
                this.dismiss_menu(cx);
                this.list_focus.focus(window, cx);
            }))
        });

        self.preview_marquee();
        let marquee_bounds = self.marquee_bounds.clone();
        let selected = self.tree.selected.len();
        let empty = self.tree.rows.is_empty();
        div()
            .id("files")
            .relative()
            .child(
                gpui::canvas(
                    move |rect, _, cx| {
                        if bounds.replace(rect) != rect {
                            cx.defer(move |cx| {
                                let _ = pane.update(cx, |_, cx| cx.notify());
                            });
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .track_focus(&self.focus)
            .key_context("FilePane")
            .on_action(
                cx.listener(|this, _: &SwitchPane, window, cx| this.other_focus.focus(window, cx)),
            )
            .on_action(cx.listener(|this, _: &OpenLeftSource, window, cx| {
                if let Some(picker) = &this.left_picker {
                    picker.update(cx, |picker, cx| picker.open(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &CompletePath, window, cx| {
                this.accept_completion(false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &PathUp, _, cx| this.move_completion(false, cx)))
            .on_action(cx.listener(|this, _: &PathDown, _, cx| this.move_completion(true, cx)))
            .on_action(cx.listener(|this, _: &DismissPath, _, cx| {
                if this.completion_names.is_empty() || this.input.read(cx).is_composing() {
                    cx.propagate();
                } else {
                    cx.stop_propagation();
                    this.close_completion(false);
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &SubmitPath, window, cx| this.submit_path(window, cx)))
            .on_action(
                cx.listener(|this, _: &Parent, window, cx| {
                    this.navigate(Navigation::Up, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &Back, window, cx| {
                    this.navigate(Navigation::Back, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &Forward, window, cx| {
                this.navigate(Navigation::Forward, window, cx)
            }))
            .on_action(cx.listener(|this, _: &Refresh, window, cx| this.refresh(window, cx)))
            .on_action(
                cx.listener(|this, _: &ToggleHidden, window, cx| this.toggle_hidden(window, cx)),
            )
            .on_action(cx.listener(|this, _: &CommitRename, window, cx| {
                cx.stop_propagation();
                this.commit_rename(window, cx);
            }))
            .on_action(cx.listener(|this, _: &CancelRename, window, cx| {
                cx.stop_propagation();
                this.cancel_rename(window, cx);
            }))
            .on_action(cx.listener(|this, _: &DismissFileMenu, window, cx| {
                if this.menu.is_some() {
                    cx.stop_propagation();
                    this.dismiss_menu(cx);
                    this.list_focus.focus(window, cx);
                }
            }))
            .child(
                self.external_drop_zone(
                    self.toolbar(theme, window, cx)
                        .id("pane-toolbar")
                        .when(theme.glassy, |header| header.bg(theme.chrome(theme.panel))),
                    None,
                    theme,
                    cx,
                ),
            )
            .when_some(self.path_error.clone(), |pane, error| {
                pane.child(motion::appear(
                    div()
                        .px_2()
                        .py_1()
                        .text_size(px(12.))
                        .text_color(theme.danger)
                        .bg(theme.danger_bg)
                        .child(error),
                    "path-error",
                    -4.,
                    motion::FAST,
                ))
            })
            .child(
                self.external_drop_zone(
                    columns
                        .header(theme, left, preferences.sort, cx)
                        .id("column-headers"),
                    None,
                    theme,
                    cx,
                ),
            )
            .child(
                self.external_drop_zone(
                    div()
                        .id("file-tree")
                        .role(Role::Tree)
                        .aria_label(self.title().to_owned())
                        .track_focus(&self.list_focus)
                        .key_context("FileList")
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .relative()
                        .overflow_hidden()
                        .on_mouse_down(MouseButton::Left, cx.listener(Self::begin_marquee))
                        .on_mouse_move(cx.listener(Self::move_marquee))
                        .on_mouse_up(MouseButton::Left, cx.listener(Self::end_marquee))
                        .on_mouse_up_out(MouseButton::Left, cx.listener(Self::end_marquee))
                        .on_action(
                            cx.listener(|this, _: &CancelMarquee, _, cx| this.cancel_marquee(cx)),
                        )
                        .child(
                            gpui::canvas(
                                move |bounds, _, _| {
                                    marquee_bounds.set(bounds);
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .size_full(),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(|this, event: &MouseDownEvent, window, cx| {
                                this.open_menu(None, event.position, window, cx);
                            }),
                        )
                        .on_action(cx.listener(|this, _: &FinderCopy, window, cx| {
                            this.finder_copy(true, window, cx)
                        }))
                        .on_action(cx.listener(|this, _: &CopyForPane, window, cx| {
                            this.finder_copy(false, window, cx)
                        }))
                        .on_action(cx.listener(|this, _: &FinderCut, _, cx| this.finder_cut(cx)))
                        .on_action(cx.listener(|this, _: &FinderPaste, window, cx| {
                            this.finder_paste(window, cx)
                        }))
                        .on_action(cx.listener(|this, _: &CopyOther, window, cx| {
                            this.copy_to_other(window, cx)
                        }))
                        .on_action(cx.listener(|this, _: &NewFolder, window, cx| {
                            this.new_folder(this.tree.root.clone(), window, cx)
                        }))
                        .on_action(cx.listener(|this, _: &StartRename, window, cx| {
                            if this.rename.is_some() {
                                this.commit_rename(window, cx);
                                return;
                            }
                            this.start_selected_rename(window, cx)
                        }))
                        .on_action(
                            cx.listener(|this, _: &DeleteFiles, _, cx| this.delete_selected(cx)),
                        )
                        .on_action(cx.listener(|this, _: &MoveUp, _, cx| {
                            this.step(false, Selection::Single, cx)
                        }))
                        .on_action(cx.listener(|this, _: &MoveDown, _, cx| {
                            this.step(true, Selection::Single, cx)
                        }))
                        .on_action(cx.listener(|this, _: &ExtendUp, _, cx| {
                            this.step(false, Selection::Range, cx)
                        }))
                        .on_action(cx.listener(|this, _: &ExtendDown, _, cx| {
                            this.step(true, Selection::Range, cx)
                        }))
                        .on_action(cx.listener(|this, _: &Expand, window, cx| {
                            this.horizontal(true, window, cx)
                        }))
                        .on_action(cx.listener(|this, _: &Collapse, window, cx| {
                            this.horizontal(false, window, cx)
                        }))
                        .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                            this.tree.select_all();
                            this.check_copy_selection();
                            this.scroll_to_cursor();
                            cx.notify();
                        }))
                        .on_action(cx.listener(|this, _: &OpenFolder, window, cx| {
                            if let Some(index) = this.tree.cursor_index() {
                                this.open_folder(index, window, cx);
                            }
                        }))
                        .when(theme.glassy, |list| list.bg(theme.content(theme.panel)))
                        .child(list)
                        .children(self.marquee_overlay(theme))
                        .on_drag_move(cx.listener(Self::drag_move))
                        .on_drop(cx.listener(Self::drop_files))
                        .when(empty, |list| {
                            list.child(
                                div()
                                    .absolute()
                                    .top(px(8.))
                                    .left(px(8.))
                                    .text_size(px(12.))
                                    .text_color(theme.secondary_text)
                                    .child("Empty folder"),
                            )
                        })
                        .when(
                            self.drop_target
                                .as_ref()
                                .is_some_and(|drop| drop.target == Target::Root),
                            |list| {
                                // This decoration has no interaction handlers or hitbox.
                                list.child(
                                    div()
                                        .absolute()
                                        .inset(px(2.))
                                        .rounded(px(6.))
                                        .border_2()
                                        .border_color(theme.accent)
                                        .bg(theme.accent.opacity(0.2)),
                                )
                            },
                        ),
                    None,
                    theme,
                    cx,
                ),
            )
            .children(self.menu.as_ref().map(|menu| {
                menu.render(
                    selected,
                    self.run_state(),
                    self.terminal_here(),
                    self.permissions_item(),
                    self.copy_icon(),
                    theme,
                    cx,
                )
            }))
            .child(self.footer(theme, active))
            .into_any_element()
    }
}

pub fn icon_button(
    id: &'static str,
    label: &'static str,
    name: IconName,
    enabled: bool,
    theme: Theme,
) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .role(Role::Button)
        .aria_label(label)
        .h(px(28.))
        .w(px(24.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .child(icon(name).text_color(if enabled {
            theme.text
        } else {
            theme.control_border
        }))
        .when(enabled, |button| {
            button
                .cursor_pointer()
                .hover(move |style| style.bg(theme.hover))
        })
}

fn row_layout() -> Div {
    div()
        .flex()
        .items_center()
        .w_full()
        .h(ROW_HEIGHT)
        .px_2()
        .gap_2()
        .overflow_hidden()
}

#[derive(Clone, Copy)]
struct Columns {
    size: bool,
    modified: bool,
    permissions: bool,
    /// Remote panes only; the first column to hide.
    owner: bool,
    widths: ColumnWidths,
}

struct RowStyle {
    theme: Theme,
    columns: Columns,
    active: bool,
    now: file_metadata::CalendarDay,
    /// Rows marked with Cut, drawn dimmed until they are pasted.
    cut: Option<Rc<std::collections::HashSet<PathBuf>>>,
}

impl Columns {
    fn for_width(width: Pixels, widths: ColumnWidths, remote: bool) -> Self {
        let widths = widths.clamped();
        // 16 px row padding, 38 px name inset and 120 px usable filename.
        let available = f32::from(width) - 16. - 38. - 120.;
        let size = available >= widths.size + 8.;
        let modified = size && available >= widths.size + widths.modified + 16.;
        let permissions =
            modified && available >= widths.size + widths.modified + widths.permissions + 24.;
        let owner = remote
            && permissions
            && available >= widths.size + widths.modified + widths.permissions + widths.owner + 32.;
        Self {
            size,
            modified,
            permissions,
            owner,
            widths,
        }
    }

    fn header(self, theme: Theme, left: bool, sort: FileSort, cx: &Context<Pane>) -> Div {
        let cell = |column, label: &'static str| {
            let bounds = Rc::new(Cell::default());
            let measure = bounds.clone();
            let content = div()
                .h_full()
                .min_w_0()
                .flex()
                .items_center()
                .gap_1()
                .when(column == SortColumn::Size, |d| d.justify_end())
                .child(div().truncate().child(label))
                .when(sort.column == column, |d| {
                    d.child(
                        icon(IconName::ChevronDown)
                            .text_color(theme.secondary_text)
                            .size(px(12.))
                            .flex_none()
                            .when(!sort.descending, |i| {
                                i.with_transformation(gpui::Transformation::rotate(
                                    gpui::percentage(0.5),
                                ))
                            }),
                    )
                });
            div()
                .id(label)
                .debug_selector(move || label.to_owned())
                .relative()
                .h_full()
                .min_w_0()
                .when(column == SortColumn::Name, |d| d.flex_1().pl(px(38.)))
                .when(column != SortColumn::Name, |d| {
                    d.flex_none()
                        .w(px(crate::file_layout::width(self.widths, column)))
                })
                .when(
                    cx.global::<crate::file_layout::FileLayout>().drag.is_none(),
                    |d| d.cursor_pointer().hover(|d| d.bg(theme.hover)),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let layout = cx.global_mut::<crate::file_layout::FileLayout>();
                    if layout.drag.is_some() {
                        return;
                    }
                    let current = &mut layout.pane_mut(left).sort;
                    *current = FileSort {
                        column,
                        descending: current.column == column && !current.descending,
                    };
                    let sort = *current;
                    layout.commit = layout.commit.wrapping_add(1);
                    this.tree.set_sort(sort);
                    cx.refresh_windows();
                    cx.notify();
                }))
                .child(content)
                .child(
                    gpui::canvas(move |rect, _, _| measure.set(rect), |_, _, _, _| {})
                        .absolute()
                        .size_full(),
                )
                .when(column != SortColumn::Name, |d| {
                    d.child(crate::file_layout::handle(
                        ("resize", column as u32),
                        crate::file_layout::Target::Column(left, column),
                        bounds,
                        theme,
                        cx,
                    ))
                })
        };
        row_layout()
            .bg(theme.content(theme.sidebar))
            .border_b_1()
            .border_color(theme.border)
            .flex_none()
            .text_color(theme.secondary_text)
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .child(cell(SortColumn::Name, "Name"))
            .when(self.size, |r| r.child(cell(SortColumn::Size, "Size")))
            .when(self.modified, |r| {
                r.child(cell(SortColumn::Modified, "Modified"))
            })
            .when(self.permissions, |r| {
                r.child(cell(SortColumn::Permissions, "Permissions"))
            })
            .when(self.owner, |r| r.child(cell(SortColumn::Owner, "Owner")))
    }

    fn metadata(
        self,
        child: &tree::ChildNode,
        now: file_metadata::CalendarDay,
        theme: Theme,
    ) -> impl Iterator<Item = Div> {
        static TABULAR: LazyLock<FontFeatures> =
            LazyLock::new(|| FontFeatures(Arc::new(vec![("tnum".into(), 1)])));
        [
            self.size.then(|| {
                self.size_cell(child.size_text.clone())
                    .font_features(TABULAR.clone())
            }),
            self.modified.then(|| {
                self.date_cell(
                    child
                        .mtime_parts
                        .as_ref()
                        .map_or_else(|| "—".into(), |date| date.text(now)),
                )
            }),
            self.permissions.then(|| {
                self.mode_cell(child.permissions_text.clone())
                    .font_family(crate::theme::monospace())
            }),
            self.owner
                .then(|| self.owner_cell(child.owner_text.clone())),
        ]
        .into_iter()
        .flatten()
        .map(move |cell| cell.text_color(theme.secondary_text).text_size(px(12.)))
    }

    fn size_cell(self, text: impl Into<gpui::SharedString>) -> Div {
        div()
            .w(px(self.widths.size))
            .flex_none()
            .text_right()
            .truncate()
            .child(text.into())
    }

    fn date_cell(self, text: impl Into<gpui::SharedString>) -> Div {
        div()
            .w(px(self.widths.modified))
            .flex_none()
            .truncate()
            .child(text.into())
    }

    fn mode_cell(self, text: impl Into<gpui::SharedString>) -> Div {
        div()
            .w(px(self.widths.permissions))
            .flex_none()
            .truncate()
            .child(text.into())
    }

    fn owner_cell(self, text: impl Into<gpui::SharedString>) -> Div {
        div()
            .w(px(self.widths.owner))
            .flex_none()
            .truncate()
            .child(text.into())
    }
}

#[cfg(test)]
#[path = "pane_keyboard_tests.rs"]
mod keyboard_tests;

#[cfg(test)]
#[path = "pane_perf_tests.rs"]
mod perf_tests;

#[cfg(all(test, unix))]
#[path = "pane_permissions_tests.rs"]
mod permissions_tests;

#[cfg(test)]
mod column_tests {
    use super::*;

    #[test]
    fn columns_hide_progressively_without_changing_saved_widths() {
        let widths = ColumnWidths::default();
        for (width, expected) in [
            (200., (false, false, false, false)),
            (250., (true, false, false, false)),
            (400., (true, true, false, false)),
            (500., (true, true, true, false)),
            (600., (true, true, true, true)),
        ] {
            let columns = Columns::for_width(px(width), widths, true);
            assert_eq!(
                (
                    columns.size,
                    columns.modified,
                    columns.permissions,
                    columns.owner
                ),
                expected,
                "{width}"
            );
            assert_eq!(columns.widths, widths);
            // Local panes never show Owner.
            let local = Columns::for_width(px(width), widths, false);
            assert_eq!(
                (local.size, local.modified, local.permissions, local.owner),
                (expected.0, expected.1, expected.2, false)
            );
        }
        let wide = ColumnWidths {
            size: 200.,
            modified: 250.,
            permissions: 200.,
            owner: 200.,
        };
        let columns = Columns::for_width(px(500.), wide, true);
        assert!(columns.size);
        assert!(!columns.modified);
        assert!(!columns.permissions);
        assert!(!columns.owner);
        assert_eq!(columns.widths, wide);
        for w in 180..1300 {
            let c = Columns::for_width(px(w as f32), wide, true);
            let metadata = if c.size { wide.size + 8. } else { 0. }
                + if c.modified { wide.modified + 8. } else { 0. }
                + if c.permissions {
                    wide.permissions + 8.
                } else {
                    0.
                }
                + if c.owner { wide.owner + 8. } else { 0. };
            assert!(w as f32 - 54. - metadata >= 120.);
            assert!(!c.owner || c.permissions, "Owner hides first");
        }
    }
}
