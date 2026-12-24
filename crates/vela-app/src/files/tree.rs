use std::{
    cell::OnceCell,
    cmp::Ordering,
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock},
};

use super::{SharedString, filter::Filter};
use vela_core::{
    Entry,
    path::join_remote,
    settings::{FileSort, SortColumn},
    text::visible,
};

use super::metadata::Modified;

pub type PathSet = HashSet<Arc<Path>>;

pub type Child = Arc<ChildNode>;

pub struct ChildNode {
    lowercase: Option<String>,
    pub path: Arc<Path>,
    pub entry: Entry,
    pub display_name: SharedString,
    pub size_text: SharedString,
    pub permissions_text: SharedString,
    /// `owner:group`, prepared for remote listings only.
    pub owner_text: SharedString,
    pub is_text: bool,
    pub mtime_parts: Option<Modified>,
}

impl ChildNode {
    /// Whether the name holds `needle`, which is in lower case.
    pub fn matches(&self, needle: &str) -> bool {
        match &self.lowercase {
            Some(name) => name.contains(needle),
            // The name is ASCII without upper case.
            None => self
                .entry
                .name
                .to_str()
                .is_some_and(|name| name.contains(needle)),
        }
    }

    fn hidden(&self) -> bool {
        self.entry.name.as_encoded_bytes().starts_with(b".")
    }
}

enum Children {
    NotLoaded,
    Loading,
    Loaded(Vec<Child>),
    Error(Arc<str>),
}

pub enum RowState {
    Entry(Child),
    Loading(Arc<Path>),
    Error(Arc<Path>, Arc<str>),
}

pub type Listing = (Arc<Path>, Result<Vec<Child>, String>);

pub struct Row {
    pub depth: usize,
    pub expanded: bool,
    /// A folder the filter keeps only because of what it holds. Select All,
    /// ranges and the selection box pass over it: taking it would take all its
    /// contents, the hidden ones too.
    pub context: bool,
    pub state: RowState,
}

impl Row {
    pub fn path(&self) -> &Arc<Path> {
        match &self.state {
            RowState::Entry(child) => &child.path,
            RowState::Loading(path) | RowState::Error(path, _) => path,
        }
    }

    pub fn entry(&self) -> Option<&Entry> {
        match &self.state {
            RowState::Entry(child) => Some(&child.entry),
            _ => None,
        }
    }

    /// Whether a selection of several rows takes this one.
    fn selectable(&self) -> bool {
        self.entry().is_some() && !self.context
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Selection {
    Single,
    Toggle,
    Range,
}

pub struct Tree {
    pub sort: FileSort,
    pub root: PathBuf,
    pub rows: Vec<Row>,
    pub show_hidden: bool,
    pub expanded: PathSet,
    pub selected: PathSet,
    selected_paths: OnceCell<Arc<[PathBuf]>>,
    pub version: u64,
    cursor: Option<Arc<Path>>,
    cursor_index: Option<usize>,
    anchor: Option<Arc<Path>>,
    directories: HashMap<Arc<Path>, Children>,
    pub count: usize,
    filter: Option<Filter>,
    /// Rows whose name holds the filter's text.
    matches: usize,
}

impl Tree {
    pub fn new(root: PathBuf, show_hidden: bool, expanded: PathSet) -> Self {
        Self {
            sort: FileSort::default(),
            root,
            rows: Vec::new(),
            show_hidden,
            expanded,
            selected: PathSet::new(),
            selected_paths: OnceCell::new(),
            version: 0,
            cursor: None,
            cursor_index: None,
            anchor: None,
            directories: HashMap::new(),
            count: 0,
            filter: None,
            matches: 0,
        }
    }

    /// What the rows are filtered by, as it was typed.
    pub fn filter(&self) -> Option<&Filter> {
        self.filter.as_ref()
    }

    pub fn matches(&self) -> usize {
        self.matches
    }

    /// Shows only the names that hold `text`, inside every listed folder, with
    /// the folders they are in. What it hides is no longer selected, nor are
    /// those folders. When that leaves nothing selected, the first match is.
    pub fn set_filter(&mut self, text: &str) {
        self.filter = Filter::new(text);
        self.rebuild();
        for row in self.rows.iter().filter(|row| row.context) {
            self.selected.remove(row.path());
        }
        self.selected_paths.take();
        if self.filter.is_some()
            && self.selected.is_empty()
            && let Some(index) = self.rows.iter().position(Row::selectable)
        {
            self.select(index, Selection::Single);
        }
    }

    /// Everything in the folders listed so far, in the order of the rows and
    /// whether or not their folders are open. Hidden files only when shown.
    pub fn loaded_entries(&self) -> impl Iterator<Item = &Child> {
        let mut open = Vec::from_iter(self.children(&self.root).map(<[Child]>::iter));
        std::iter::from_fn(move || {
            loop {
                let Some(child) = open.last_mut()?.next() else {
                    open.pop();
                    continue;
                };
                if !self.shows(child) {
                    continue;
                }
                if child.entry.is_directory() {
                    open.extend(self.children(&child.path).map(<[Child]>::iter));
                }
                return Some(child);
            }
        })
    }

    fn children(&self, path: &Path) -> Option<&[Child]> {
        match self.directories.get(path) {
            Some(Children::Loaded(children)) => Some(children),
            _ => None,
        }
    }

    fn shows(&self, child: &ChildNode) -> bool {
        self.show_hidden || !child.hidden()
    }

    /// Opens the folders `path` is in and selects it. False when it is not
    /// among [`Self::loaded_entries`], and then nothing changes.
    pub fn reveal(&mut self, path: &Path) -> bool {
        let Some(child) = self
            .loaded_entries()
            .find(|child| child.path.as_ref() == path)
        else {
            return false;
        };
        let path = child.path.clone();
        self.filter = None;
        self.expanded.extend(
            path.ancestors()
                .skip(1)
                .take_while(|folder| *folder != self.root)
                .map(Arc::from),
        );
        self.rebuild();
        let index = self.rows.iter().position(|row| *row.path() == path);
        if let Some(index) = index {
            self.select(index, Selection::Single);
        }
        index.is_some()
    }

    /// The root folder's contents are known.
    pub fn listed(&self) -> bool {
        matches!(
            self.directories.get(self.root.as_path()),
            Some(Children::Loaded(_))
        )
    }

    pub fn set_sort(&mut self, sort: FileSort) {
        if self.sort == sort {
            return;
        }
        self.sort = sort;
        for children in self.directories.values_mut() {
            if let Children::Loaded(children) = children {
                sort_children(children, sort);
            }
        }
        self.rebuild();
    }

    pub fn begin(&mut self, path: Arc<Path>) {
        self.directories.insert(path, Children::Loading);
        self.rebuild();
    }

    pub fn finish(&mut self, path: Arc<Path>, result: Result<Vec<Child>, String>) {
        self.install(path, result);
        self.rebuild();
    }

    fn install(&mut self, path: Arc<Path>, result: Result<Vec<Child>, String>) {
        self.directories.insert(
            path,
            match result {
                Ok(mut entries) => {
                    sort_children(&mut entries, self.sort);
                    Children::Loaded(entries)
                }
                Err(error) => Children::Error(error.into()),
            },
        );
    }

    pub fn refresh(&mut self, listings: Vec<Listing>) {
        self.directories.clear();
        self.refresh_branches(listings);
    }

    pub fn has_branch(&self, path: &Path) -> bool {
        self.directories.contains_key(path)
    }

    /// Whether a loaded listing shows that `path`, or one of its ancestors, is gone.
    pub fn lists_without(&self, path: &Path) -> bool {
        path.ancestors().any(|item| {
            item.parent()
                .and_then(|parent| self.directories.get(parent))
                .is_some_and(|children| {
                    matches!(children, Children::Loaded(children)
                        if !children.iter().any(|child| *child.path == *item))
                })
        })
    }

    pub fn refresh_branches(&mut self, listings: Vec<Listing>) {
        for (path, result) in listings {
            self.install(path, result);
        }
        // An expanded path can be hidden by a collapsed ancestor. Only discard it
        // when a fresh listing proves that one of the components is gone.
        let directories = &self.directories;
        let root = &self.root;
        let mut surviving = HashSet::<&Path>::new();
        let mut pending = vec![root.as_path()];
        while let Some(parent) = pending.pop() {
            if let Some(Children::Loaded(children)) = directories.get(parent) {
                for child in children
                    .iter()
                    .take_while(|child| child.entry.is_directory())
                {
                    if surviving.insert(&child.path) {
                        pending.push(&child.path);
                    }
                }
            }
        }
        let exists = |path: &Path| {
            path.ancestors()
                .take_while(|path| *path != root && !surviving.contains(*path))
                .all(|path| {
                    match path.parent().and_then(|parent| {
                        directories.get(parent).map(|children| (parent, children))
                    }) {
                        Some((parent, Children::Loaded(children))) => {
                            // Ancestors with a failed or missing listing may have cached children.
                            parent != root
                                && !surviving.contains(parent)
                                && children
                                    .iter()
                                    .take_while(|child| child.entry.is_directory())
                                    .any(|child| child.path.as_ref() == path)
                        }
                        _ => true,
                    }
                })
        };
        self.expanded.retain(|path| exists(path));
        let stale: Vec<_> = directories
            .keys()
            .filter(|path| !exists(path))
            .cloned()
            .collect();
        for path in stale {
            self.directories.remove(&path);
        }
        self.rebuild();
    }

    // Claim reachable loads together, so restoring many expanded folders needs
    // one flatten pass and never starts a second request for the same path.
    pub fn claim_loads(&mut self) -> Vec<Arc<Path>> {
        // From the listings and not from the rows, so that a filter neither
        // delays a load nor starts one when it goes.
        let mut pending = Vec::new();
        let mut open = vec![self.root.as_path()];
        while let Some(path) = open.pop() {
            for child in self
                .children(path)
                .unwrap_or_default()
                .iter()
                .take_while(|child| child.entry.is_directory())
                .filter(|child| self.shows(child) && self.expanded.contains(&child.path))
            {
                if self.directories.contains_key(&child.path) {
                    open.push(&child.path);
                } else {
                    pending.push(child.path.clone());
                }
            }
        }
        for path in &pending {
            self.directories.insert(path.clone(), Children::Loading);
        }
        if !pending.is_empty() {
            self.rebuild();
        }
        pending
    }

    pub fn set_expanded(&mut self, path: Arc<Path>, expanded: bool) {
        if let Some(filter) = &mut self.filter {
            filter.folders.insert(path.clone(), expanded);
        }
        if expanded {
            self.expanded.insert(path.clone());
            if matches!(self.directories.get(&path), Some(Children::Error(_))) {
                self.directories.remove(&path);
            }
        } else {
            self.expanded.remove(&path);
            let was_descendant = self
                .cursor
                .as_deref()
                .is_some_and(|cursor| cursor != path.as_ref() && cursor.starts_with(&path));
            if was_descendant {
                self.cursor = Some(path);
            }
        }
        self.rebuild();
    }

    pub fn toggle_hidden(&mut self) {
        self.show_hidden = !self.show_hidden;
        self.rebuild();
    }

    pub fn cursor_index(&self) -> Option<usize> {
        self.cursor_index
    }

    pub fn select(&mut self, index: usize, mode: Selection) {
        let Some(row) = self.rows.get(index).filter(|row| row.entry().is_some()) else {
            return;
        };
        let path = row.path().clone();
        match mode {
            Selection::Single => {
                self.selected.clear();
                self.selected.insert(path.clone());
                self.anchor = Some(path.clone());
            }
            Selection::Toggle => {
                if !self.selected.remove(&path) {
                    self.selected.insert(path.clone());
                }
                self.anchor = Some(path.clone());
            }
            Selection::Range => {
                let anchor = self
                    .anchor
                    .clone()
                    .or_else(|| self.cursor.clone())
                    .unwrap_or_else(|| path.clone());
                let start = self
                    .rows
                    .iter()
                    .position(|row| row.path() == &anchor && row.entry().is_some())
                    .unwrap_or(index);
                self.selected = self.rows[start.min(index)..=start.max(index)]
                    .iter()
                    .filter(|row| row.selectable())
                    .map(|row| row.path().clone())
                    .collect();
                self.anchor = Some(anchor);
            }
        }
        self.cursor = Some(path);
        self.cursor_index = Some(index);
        self.selected_paths.take();
    }

    /// Select entry rows between directed edges, retaining a fixed gesture base.
    /// Visits visible model rows, including those outside the virtualized viewport.
    pub fn select_rows(
        &mut self,
        edges: Option<(usize, usize)>,
        base: &PathSet,
        mode: Selection,
    ) -> bool {
        let range = edges.map(|(a, b)| a.min(b)..=a.max(b));
        let mut changed = false;
        for (index, row) in self.rows.iter().enumerate() {
            if !row.selectable() {
                continue;
            }
            let hit = range.as_ref().is_some_and(|range| range.contains(&index));
            let selected = match mode {
                Selection::Single => hit,
                Selection::Range => hit || base.contains(row.path()),
                Selection::Toggle => hit ^ base.contains(row.path()),
            };
            if selected {
                changed |= self.selected.insert(row.path().clone());
            } else {
                changed |= self.selected.remove(row.path());
            }
        }
        if let Some((a, b)) = edges {
            let indices = a.min(b)..=a.max(b).min(self.rows.len().saturating_sub(1));
            let mut entries = indices.filter(|&i| self.rows.get(i).is_some_and(Row::selectable));
            let first = entries.next();
            let last = entries.next_back().or(first);
            let (start, end) = if a <= b { (first, last) } else { (last, first) };
            self.anchor = start.map(|i| self.rows[i].path().clone());
            self.cursor_index = end;
            self.cursor = end.map(|i| self.rows[i].path().clone());
        }
        if changed {
            self.selected_paths.take();
        }
        changed
    }

    pub fn step(&mut self, down: bool, mode: Selection) {
        let next = if down {
            let start = self.cursor_index.map_or(0, |cursor| cursor + 1);
            (start..self.rows.len()).find(|&i| self.rows[i].entry().is_some())
        } else {
            let end = self.cursor_index.unwrap_or(self.rows.len());
            (0..end).rfind(|&i| self.rows[i].entry().is_some())
        };
        if let Some(index) = next {
            self.select(index, mode);
        }
    }

    pub fn select_parent(&mut self, index: usize) {
        let depth = self.rows[index].depth;
        if let Some(index) = self.rows[..index]
            .iter()
            .rposition(|row| row.depth < depth && row.entry().is_some())
        {
            self.select(index, Selection::Single);
        }
    }

    pub fn select_all(&mut self) {
        self.selected = self
            .rows
            .iter()
            .filter(|row| row.selectable())
            .map(|row| row.path().clone())
            .collect();
        if self.cursor.is_none() {
            self.cursor_index = self.rows.iter().position(Row::selectable);
            self.cursor = self
                .cursor_index
                .map(|index| self.rows[index].path().clone());
        }
        self.anchor = self.cursor.clone();
        self.selected_paths.take();
    }

    pub fn replace_selection(&mut self, selected: PathSet) {
        self.selected = selected;
        if self.filter.is_some() {
            // Not what the filter hides.
            self.selected = self
                .rows
                .iter()
                .map(Row::path)
                .filter(|path| self.selected.contains(*path))
                .cloned()
                .collect();
        }
        self.selected_paths.take();
    }

    pub fn selected_paths(&self) -> Arc<[PathBuf]> {
        self.selected_paths
            .get_or_init(|| {
                static EMPTY: LazyLock<Arc<[PathBuf]>> = LazyLock::new(|| Arc::from([]));
                if self.selected.is_empty() {
                    EMPTY.clone()
                } else if let Some(row) = self.cursor_index.and_then(|i| self.rows.get(i))
                    && self.selected.len() == 1
                    && self.selected.contains(row.path())
                {
                    Arc::from([row.path().to_path_buf()])
                } else {
                    self.rows
                        .iter()
                        .filter(|row| self.selected.contains(row.path()))
                        .map(|row| row.path().to_path_buf())
                        .collect()
                }
            })
            .clone()
    }

    fn rebuild(&mut self) {
        self.version = self.version.wrapping_add(1);
        self.rows.clear();
        let mut flatten = Flatten {
            directories: &self.directories,
            expanded: &self.expanded,
            show_hidden: self.show_hidden,
            filter: self.filter.as_ref(),
            rows: &mut self.rows,
            count: 0,
            matches: 0,
        };
        flatten.folder(&self.root, 0, false);
        (self.count, self.matches) = (flatten.count, flatten.matches);
        self.cursor_index = None;
        if self.selected.is_empty() && self.cursor.is_none() && self.anchor.is_none() {
            return;
        }
        let mut selected = PathSet::with_capacity(self.selected.len());
        let mut anchor_visible = false;
        for (index, row) in self.rows.iter().enumerate() {
            if row.entry().is_none() {
                continue;
            }
            let path = row.path();
            if self.cursor.as_ref() == Some(path) {
                self.cursor_index = Some(index);
            }
            if self.anchor.as_ref() == Some(path) {
                anchor_visible = true;
            }
            if self.selected.contains(path) {
                selected.insert(path.clone());
            }
        }
        self.selected = selected;
        if self.cursor_index.is_none() {
            self.cursor = None;
        }
        if !anchor_visible {
            self.anchor = self.cursor.clone();
        }
        self.selected_paths.take();
    }
}

struct Flatten<'a> {
    directories: &'a HashMap<Arc<Path>, Children>,
    expanded: &'a PathSet,
    show_hidden: bool,
    filter: Option<&'a Filter>,
    rows: &'a mut Vec<Row>,
    count: usize,
    matches: usize,
}

impl Flatten<'_> {
    /// Adds the rows of a folder's contents. `whole` leaves the filter out: it
    /// is in a folder opened by hand while filtering.
    fn folder(&mut self, path: &Path, depth: usize, whole: bool) {
        let filter = self.filter.filter(|_| !whole);
        let state = match self.directories.get(path).unwrap_or(&Children::NotLoaded) {
            Children::Loaded(children) => {
                for child in children {
                    if !self.show_hidden && child.hidden() {
                        continue;
                    }
                    match filter {
                        Some(filter) => self.filtered(child, filter, depth),
                        None => {
                            let open =
                                child.entry.is_directory() && self.expanded.contains(&child.path);
                            self.push(child, depth, open);
                            if open {
                                self.folder(&child.path, depth + 1, whole);
                            }
                        }
                    }
                }
                return;
            }
            Children::NotLoaded => return,
            // Only the whole pane's own state matters while filtering.
            _ if filter.is_some() && depth > 0 => return,
            Children::Loading => RowState::Loading(path.into()),
            Children::Error(error) => RowState::Error(path.into(), error.clone()),
        };
        self.rows.push(Row {
            depth,
            expanded: false,
            context: false,
            state,
        });
    }

    fn push(&mut self, child: &Child, depth: usize, expanded: bool) {
        self.rows.push(Row {
            depth,
            expanded,
            context: false,
            state: RowState::Entry(child.clone()),
        });
        self.count += 1;
    }

    /// Adds `child` when its name matches, when something inside it does or
    /// when it was opened or closed by hand since the text changed.
    fn filtered(&mut self, child: &Child, filter: &Filter, depth: usize) {
        let hit = child.matches(filter.needle());
        let folder = child.entry.is_directory();
        if !hit && !folder {
            return;
        }
        let index = self.rows.len();
        self.push(child, depth, false);
        self.matches += usize::from(hit);
        let mut keep = hit;
        if folder {
            let choice = filter.folders.get(&child.path).copied();
            if choice != Some(false) {
                self.folder(&child.path, depth + 1, choice == Some(true));
            }
            let open = choice == Some(true) || self.rows.len() > index + 1;
            keep |= open || choice.is_some();
            self.rows[index].expanded = open;
        }
        if keep {
            self.rows[index].context = !hit;
        } else {
            self.rows.pop();
            self.count -= 1;
        }
    }
}

// Prepare the entries off the UI thread. Keep filesystem names intact in paths.
pub fn prepare(path: &Path, entries: Vec<Entry>) -> Vec<Child> {
    prepare_for(path, entries, false)
}

/// Like `prepare` for an SFTP listing, whose paths stay POSIX on Windows.
pub fn prepare_remote(path: &Path, entries: Vec<Entry>) -> Vec<Child> {
    prepare_for(path, entries, true)
}

fn prepare_for(path: &Path, entries: Vec<Entry>, remote: bool) -> Vec<Child> {
    let mut children = Vec::with_capacity(entries.len());
    let mut scratch = PathBuf::new();
    let mut modified = None;
    // Most entries share an owner, so they share one label.
    let mut owner: Option<(OwnerKey, SharedString)> = None;
    for entry in entries {
        let bytes = entry.name.as_encoded_bytes();
        #[cfg(unix)]
        let valid = !bytes.is_empty() && bytes != b"." && bytes != b".." && !bytes.contains(&b'/');
        #[cfg(windows)]
        let valid = matches!(Path::new(&entry.name).components().next(), Some(std::path::Component::Normal(name)) if name == entry.name);
        if !valid {
            continue;
        }
        if remote && cfg!(windows) {
            scratch = join_remote(path, &entry.name);
        } else {
            scratch.clear();
            scratch.push(path);
            scratch.push(&entry.name);
        }
        let mtime_parts = entry.mtime.and_then(|time| {
            // Floor negative timestamps too; display precision is one minute.
            let seconds = match time.duration_since(std::time::UNIX_EPOCH) {
                Ok(d) => i64::try_from(d.as_secs()).ok()?,
                Err(e) => {
                    -i64::try_from(e.duration().as_secs()).ok()?
                        - i64::from(e.duration().subsec_nanos() != 0)
                }
            };
            let minute = seconds.div_euclid(60);
            if modified.as_ref().is_none_or(|(key, _)| *key != minute) {
                modified = Some((minute, Modified::new(time)));
            }
            modified.as_ref().and_then(|(_, value)| value.clone())
        });
        children.push(Arc::new(ChildNode {
            lowercase: if bytes.is_ascii() {
                bytes
                    .iter()
                    .any(u8::is_ascii_uppercase)
                    .then(|| entry.name.to_string_lossy().to_ascii_lowercase())
            } else {
                Some(entry.name.to_string_lossy().to_lowercase())
            },
            path: Arc::from(scratch.as_path()),
            display_name: SharedString::from(visible(&entry.name.to_string_lossy())),
            size_text: super::metadata::size_shared(&entry),
            permissions_text: super::metadata::permissions_shared(&entry),
            owner_text: if remote {
                let key = OwnerKey::of(&entry);
                match &owner {
                    Some((last, text)) if *last == key => text.clone(),
                    _ => {
                        let text = super::metadata::owner_shared(&entry);
                        owner = Some((key, text.clone()));
                        text
                    }
                }
            } else {
                SharedString::from("—")
            },
            is_text: vela_core::local::has_text_extension(Path::new(&entry.name)),
            mtime_parts,
            entry,
        }));
    }
    children
}

#[derive(PartialEq)]
struct OwnerKey(Option<u32>, Option<u32>, Option<Arc<str>>, Option<Arc<str>>);

impl OwnerKey {
    fn of(entry: &Entry) -> Self {
        Self(
            entry.uid,
            entry.gid,
            entry.owner_name.clone(),
            entry.group_name.clone(),
        )
    }
}

/// Owner, then group. Each half orders numeric-only ids first, by id, then
/// names in natural order, which keeps the order total. Entries with no owner
/// or group are missing metadata and order like other columns.
fn owner_order(a: &Entry, b: &Entry) -> Ordering {
    fn part(a: (Option<&str>, Option<u32>), b: (Option<&str>, Option<u32>)) -> Ordering {
        match (a.0, b.0) {
            (Some(x), Some(y)) => natural_cmp(x.as_bytes(), y.as_bytes()).then_with(|| x.cmp(y)),
            (None, None) => a.1.cmp(&b.1),
            (None, Some(_)) => Ordering::Less,
            (Some(_), None) => Ordering::Greater,
        }
    }
    let known = |entry: &Entry| {
        entry.owner_name.is_some()
            || entry.uid.is_some()
            || entry.group_name.is_some()
            || entry.gid.is_some()
    };
    known(a).cmp(&known(b)).then_with(|| {
        part(
            (a.owner_name.as_deref(), a.uid),
            (b.owner_name.as_deref(), b.uid),
        )
        .then_with(|| {
            part(
                (a.group_name.as_deref(), a.gid),
                (b.group_name.as_deref(), b.gid),
            )
        })
    })
}

fn sort_children(children: &mut [Child], sort: FileSort) {
    children.sort_unstable_by(|a, b| {
        b.entry
            .is_directory()
            .cmp(&a.entry.is_directory())
            .then_with(|| {
                let name = || {
                    natural_cmp(
                        a.lowercase
                            .as_deref()
                            .map_or(a.entry.name.as_encoded_bytes(), str::as_bytes),
                        b.lowercase
                            .as_deref()
                            .map_or(b.entry.name.as_encoded_bytes(), str::as_bytes),
                    )
                    .then_with(|| a.entry.name.cmp(&b.entry.name))
                };
                let order = match sort.column {
                    SortColumn::Name => name(),
                    SortColumn::Size => a.entry.size.cmp(&b.entry.size),
                    SortColumn::Modified => a.entry.mtime.cmp(&b.entry.mtime),
                    SortColumn::Permissions => a
                        .entry
                        .mode
                        .map(|m| m & 0o7777)
                        .cmp(&b.entry.mode.map(|m| m & 0o7777)),
                    SortColumn::Owner => owner_order(&a.entry, &b.entry),
                };
                let order = if sort.descending {
                    order.reverse()
                } else {
                    order
                };
                order.then_with(name)
            })
    });
}

fn natural_cmp(mut a: &[u8], mut b: &[u8]) -> Ordering {
    while let (Some(&x), Some(&y)) = (a.first(), b.first()) {
        let order = if x.is_ascii_digit() && y.is_ascii_digit() {
            let (digits_a, rest_a) =
                a.split_at(a.iter().take_while(|b| b.is_ascii_digit()).count());
            let (digits_b, rest_b) =
                b.split_at(b.iter().take_while(|b| b.is_ascii_digit()).count());
            let significant = |digits: &[u8]| digits.iter().take_while(|&&b| b == b'0').count();
            let value_a = &digits_a[significant(digits_a)..];
            let value_b = &digits_b[significant(digits_b)..];
            (a, b) = (rest_a, rest_b);
            value_a
                .len()
                .cmp(&value_b.len())
                .then_with(|| value_a.cmp(value_b))
                .then_with(|| digits_a.len().cmp(&digits_b.len()))
        } else {
            (a, b) = (&a[1..], &b[1..]);
            x.cmp(&y)
        };
        if order != Ordering::Equal {
            return order;
        }
    }
    a.len().cmp(&b.len())
}

#[derive(Clone, Copy)]
pub enum Navigation {
    Open,
    Back,
    Forward,
    Up,
}

#[derive(Default)]
pub struct History {
    back: Vec<PathBuf>,
    forward: Vec<PathBuf>,
}

impl History {
    pub fn target<'a>(&'a self, current: &'a Path, direction: Navigation) -> Option<&'a Path> {
        match direction {
            Navigation::Back => self.back.last().map(PathBuf::as_path),
            Navigation::Forward => self.forward.last().map(PathBuf::as_path),
            Navigation::Up => current.parent(),
            Navigation::Open => None,
        }
    }

    pub fn commit(&mut self, previous: PathBuf, direction: Navigation) {
        match direction {
            Navigation::Back => {
                self.back.pop();
                self.forward.push(previous);
            }
            Navigation::Forward => {
                self.forward.pop();
                self.back.push(previous);
            }
            Navigation::Open | Navigation::Up => {
                self.back.push(previous);
                self.forward.clear();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;
    use vela_core::EntryKind::{self, Directory, File, Symlink};

    fn entry(name: &str, kind: EntryKind) -> Entry {
        Entry {
            name: name.into(),
            kind,
            symlink_target_kind: None,
            size: None,
            mtime: None,
            mode: None,
            uid: None,
            gid: None,
            owner_name: None,
            group_name: None,
        }
    }

    fn path(relative: &str) -> Arc<Path> {
        Path::new("/root").join(relative).into()
    }

    fn listing(relative: &str, entries: Vec<Entry>) -> Listing {
        let path = path(relative);
        let children = prepare(&path, entries);
        (path, Ok(children))
    }

    fn tree(entries: Vec<Entry>) -> Tree {
        let mut tree = Tree::new("/root".into(), false, PathSet::new());
        let (path, result) = listing("", entries);
        tree.finish(path, result);
        tree
    }

    #[test]
    fn owner_sorts_by_name_then_id_with_missing_first() {
        let owned = |name: &str, owner: Option<&str>, uid: Option<u32>, group: Option<&str>| {
            let mut entry = entry(name, File);
            entry.owner_name = owner.map(Arc::from);
            entry.uid = uid;
            entry.group_name = group.map(Arc::from);
            entry.gid = uid;
            entry
        };
        let mut tree = tree(vec![
            owned("e", Some("bob"), Some(1001), Some("staff")),
            owned("d", Some("alice"), Some(1000), Some("wheel")),
            owned("c", Some("alice"), Some(1000), Some("staff")),
            owned("b", None, Some(33), None),
            owned("a", None, None, None),
            owned("f", Some("user10"), Some(1010), Some("staff")),
            owned("g", Some("user9"), Some(1009), Some("staff")),
            owned("h", None, Some(0), None),
        ]);
        tree.set_sort(FileSort {
            column: SortColumn::Owner,
            descending: false,
        });
        let ascending: Vec<_> = names(&tree).into_iter().map(|(name, _)| name).collect();
        assert_eq!(ascending, ["a", "h", "b", "c", "d", "e", "g", "f"]);
        tree.set_sort(FileSort {
            column: SortColumn::Owner,
            descending: true,
        });
        let descending: Vec<_> = names(&tree).into_iter().map(|(name, _)| name).collect();
        assert_eq!(descending, ["f", "g", "e", "d", "c", "b", "h", "a"]);
    }

    #[test]
    fn remote_listings_share_owner_labels() {
        let mut first = entry("a", File);
        first.owner_name = Some("alice".into());
        first.group_name = Some("staff".into());
        let mut second = entry("b", File);
        second.owner_name = first.owner_name.clone();
        second.group_name = first.group_name.clone();
        let mut numeric = entry("c", File);
        numeric.uid = Some(1000);
        numeric.gid = Some(100);
        let children = prepare_remote(
            Path::new("/srv"),
            vec![first, second, numeric, entry("d", File)],
        );
        assert_eq!(&*children[0].owner_text, "alice:staff");
        assert_eq!(&*children[1].owner_text, "alice:staff");
        assert_eq!(&*children[2].owner_text, "1000:100");
        assert_eq!(&*children[3].owner_text, "—");
        let local = prepare(Path::new("/srv"), vec![numeric_entry()]);
        assert_eq!(
            &*local[0].owner_text, "—",
            "local panes have no Owner column"
        );

        fn numeric_entry() -> Entry {
            let mut entry = entry("n", File);
            entry.uid = Some(1);
            entry
        }
    }

    fn names(tree: &Tree) -> Vec<(&str, usize)> {
        tree.rows
            .iter()
            .filter_map(|row| Some((row.entry()?.name.to_str()?, row.depth)))
            .collect()
    }

    #[test]
    fn all_columns_resort_cached_and_new_subtrees_with_directories_first() {
        for column in [
            SortColumn::Name,
            SortColumn::Size,
            SortColumn::Modified,
            SortColumn::Permissions,
            SortColumn::Owner,
        ] {
            for descending in [false, true] {
                let entries = || {
                    let mut low = entry("a2", File);
                    low.size = Some(2);
                    low.mtime = Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(2));
                    low.mode = Some(0o100600);
                    low.owner_name = Some("alice".into());
                    let mut high = entry("a10", File);
                    high.size = Some(10);
                    high.mtime = Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(10));
                    high.mode = Some(0o100755);
                    high.owner_name = Some("bob".into());
                    vec![high, entry("z", Directory), low, entry("b", Directory)]
                };
                let mut tree = tree(entries());
                tree.set_expanded(path("b"), true);
                tree.finish(
                    path("b"),
                    Ok(prepare(
                        &path("b"),
                        entries()
                            .into_iter()
                            .filter(|e| !e.is_directory())
                            .collect(),
                    )),
                );
                let before = tree.version;
                tree.set_sort(FileSort { column, descending });
                if column != SortColumn::Name || descending {
                    assert!(tree.version > before);
                }
                let expected = if descending && column == SortColumn::Name {
                    vec![
                        ("z", 0),
                        ("b", 0),
                        ("a10", 1),
                        ("a2", 1),
                        ("a10", 0),
                        ("a2", 0),
                    ]
                } else if descending {
                    vec![
                        ("b", 0),
                        ("a10", 1),
                        ("a2", 1),
                        ("z", 0),
                        ("a10", 0),
                        ("a2", 0),
                    ]
                } else {
                    vec![
                        ("b", 0),
                        ("a2", 1),
                        ("a10", 1),
                        ("z", 0),
                        ("a2", 0),
                        ("a10", 0),
                    ]
                };
                assert_eq!(names(&tree), expected, "{column:?} {descending}");
                tree.finish(
                    path("b"),
                    Ok(prepare(
                        &path("b"),
                        entries()
                            .into_iter()
                            .filter(|e| !e.is_directory())
                            .rev()
                            .collect(),
                    )),
                );
                assert_eq!(names(&tree), expected);
            }
        }
    }

    #[test]
    fn remote_listing_paths_are_posix() {
        let root = Path::new("/home/user");
        let children = prepare_remote(root, vec![entry("project", Directory)]);
        let text = vela_core::path::remote_text(&children[0].path);
        assert_eq!(text, "/home/user/project");
        let nested = prepare_remote(&children[0].path, vec![entry("src", Directory)]);
        assert_eq!(
            vela_core::path::remote_text(&nested[0].path),
            "/home/user/project/src"
        );
        assert_eq!(nested[0].path.parent(), Some(children[0].path.as_ref()));
        let at_root = prepare_remote(Path::new("/"), vec![entry("etc", Directory)]);
        assert_eq!(vela_core::path::remote_text(&at_root[0].path), "/etc");
    }

    #[cfg(windows)]
    #[test]
    fn local_listing_paths_keep_native_separators() {
        let children = prepare(Path::new(r"C:\Users\a"), vec![entry("b", Directory)]);
        assert_eq!(children[0].path.to_str(), Some(r"C:\Users\a\b"));
    }

    #[test]
    fn metadata_missing_values_and_ties_use_natural_then_exact_names() {
        for column in [
            SortColumn::Size,
            SortColumn::Modified,
            SortColumn::Permissions,
            SortColumn::Owner,
        ] {
            for descending in [false, true] {
                let mut known = entry("known", File);
                known.uid = Some(0);
                known.size = Some(0);
                known.mtime = Some(std::time::UNIX_EPOCH);
                known.mode = Some(0o100000);
                let mut tree = tree(vec![
                    known,
                    entry("é2", File),
                    entry("É2", File),
                    entry("a10", File),
                    entry("A2", File),
                    entry("a2", File),
                ]);
                tree.set_sort(FileSort { column, descending });
                let mut expected = vec![("A2", 0), ("a2", 0), ("a10", 0), ("É2", 0), ("é2", 0)];
                if descending {
                    expected.insert(0, ("known", 0));
                } else {
                    expected.push(("known", 0));
                }
                assert_eq!(names(&tree), expected);
            }
        }
    }

    #[test]
    fn sorts_directories_and_links_before_natural_case_insensitive_names() {
        let mut link = entry("link", Symlink);
        link.symlink_target_kind = Some(Directory);
        let tree = tree(vec![
            entry("archivo10", File),
            entry("archivo2", File),
            entry("ArchivO1", File),
            link,
            entry("Zeta", Directory),
        ]);
        assert_eq!(
            names(&tree),
            vec![
                ("link", 0),
                ("Zeta", 0),
                ("ArchivO1", 0),
                ("archivo2", 0),
                ("archivo10", 0)
            ]
        );
    }

    #[test]
    fn flattens_loading_error_and_loaded_children_in_place() {
        let mut tree = Tree::new("/root".into(), false, PathSet::new());
        tree.begin(path(""));
        assert!(matches!(tree.rows[0].state, RowState::Loading(_)));
        let (root, result) = listing("", vec![entry("a", Directory), entry("z", File)]);
        tree.finish(root, result);
        tree.set_expanded(path("a"), true);
        assert_eq!(tree.claim_loads(), vec![path("a")]);
        assert!(tree.claim_loads().is_empty());
        assert!(matches!(tree.rows[1].state, RowState::Loading(_)));
        assert_eq!(tree.rows[1].depth, 1);
        assert_eq!(tree.count, 2);
        tree.finish(path("a"), Err("permission denied".into()));
        assert!(
            matches!(&tree.rows[1].state, RowState::Error(_, error) if error.as_ref() == "permission denied")
        );
        tree.set_expanded(path("a"), false);
        assert_eq!(names(&tree), vec![("a", 0), ("z", 0)]);
        tree.set_expanded(path("a"), true);
        assert_eq!(tree.claim_loads(), vec![path("a")]);
        let (folder, result) = listing("a", vec![entry("b", Directory), entry("f", File)]);
        tree.finish(folder, result);
        tree.set_expanded(path("a/b"), true);
        assert_eq!(tree.claim_loads(), vec![path("a/b")]);
        let (folder, result) = listing("a/b", vec![entry("g", File)]);
        tree.finish(folder, result);
        assert_eq!(
            names(&tree),
            vec![("a", 0), ("b", 1), ("g", 2), ("f", 1), ("z", 0)]
        );
    }

    #[test]
    fn a_folder_collapsed_while_loading_is_listed_once() {
        let mut tree = tree(vec![entry("a", Directory), entry("z", File)]);
        tree.set_expanded(path("a"), true);
        assert_eq!(tree.claim_loads(), vec![path("a")]);
        for expanded in [false, true, false, true, false] {
            tree.set_expanded(path("a"), expanded);
            assert!(tree.claim_loads().is_empty());
            let loading = matches!(tree.rows[1].state, RowState::Loading(_));
            assert_eq!(loading, expanded);
        }
        // The listing lands while the folder is closed, and shows on reopening.
        let (folder, result) = listing("a", vec![entry("f", File)]);
        tree.finish(folder, result);
        assert_eq!(names(&tree), vec![("a", 0), ("z", 0)]);
        tree.set_expanded(path("a"), true);
        assert!(tree.claim_loads().is_empty());
        assert_eq!(names(&tree), vec![("a", 0), ("f", 1), ("z", 0)]);
    }

    #[test]
    fn marquee_modes_directed_edges_and_status_rows() {
        let mut tree = tree(vec![
            entry("a", Directory),
            entry("b", File),
            entry("c", File),
            entry("d", File),
        ]);
        tree.set_expanded(path("a"), true);
        tree.claim_loads(); // index 1 is Loading
        let base = PathSet::from([path("a"), path("d")]);
        assert!(tree.select_rows(Some((3, 1)), &base, Selection::Single));
        assert_eq!(tree.selected, PathSet::from([path("b"), path("c")]));
        assert_eq!(tree.anchor, Some(path("c")));
        assert_eq!(tree.cursor_index(), Some(2));
        assert!(!tree.select_rows(Some((3, 1)), &base, Selection::Single));
        tree.select_rows(Some((0, 2)), &base, Selection::Range);
        assert_eq!(
            tree.selected,
            PathSet::from([path("a"), path("b"), path("d")])
        );
        tree.select_rows(Some((0, 2)), &base, Selection::Toggle);
        assert_eq!(tree.selected, PathSet::from([path("b"), path("d")]));
        assert_eq!(tree.anchor, Some(path("a")));
        assert_eq!(tree.cursor_index(), Some(2));
        tree.select_rows(None, &base, Selection::Range);
        assert_eq!(tree.selected, base);
        tree.select_rows(None, &base, Selection::Single);
        assert!(tree.selected_paths().is_empty());
        tree.select_rows(Some((1, 1)), &base, Selection::Single);
        assert!(tree.selected.is_empty());
        assert_eq!(tree.cursor_index(), None);
    }

    #[test]
    fn selects_single_toggle_range_keyboard_and_all_without_status_rows() {
        let mut tree = tree(vec![
            entry("a", Directory),
            entry("b", File),
            entry("c", File),
            entry("d", File),
        ]);
        tree.set_expanded(path("a"), true);
        tree.claim_loads();
        tree.select(2, Selection::Single);
        assert_eq!(tree.selected, PathSet::from([path("b")]));
        tree.select(4, Selection::Toggle);
        assert_eq!(tree.selected, PathSet::from([path("b"), path("d")]));
        tree.select(4, Selection::Toggle);
        assert_eq!(tree.selected, PathSet::from([path("b")]));
        tree.select(0, Selection::Range);
        assert_eq!(
            tree.selected,
            PathSet::from([path("a"), path("b"), path("c"), path("d")])
        );
        tree.step(true, Selection::Range);
        assert_eq!(
            tree.selected,
            PathSet::from([path("b"), path("c"), path("d")])
        );
        tree.step(true, Selection::Single);
        assert_eq!(tree.selected, PathSet::from([path("c")]));
        tree.select_all();
        assert_eq!(tree.selected.len(), 4);
    }

    #[test]
    fn collapse_and_hidden_filter_clear_descendants_and_restore_cached_expansion() {
        let mut tree = tree(vec![entry("a", Directory), entry(".secret", File)]);
        let (a, result) = listing("a", vec![entry("b", Directory)]);
        let (b, nested) = listing("a/b", vec![entry("c", File)]);
        tree.set_expanded(a.clone(), true);
        tree.finish(a.clone(), result);
        tree.set_expanded(b.clone(), true);
        tree.finish(b, nested);
        tree.select(2, Selection::Single);
        tree.select_parent(2);
        assert_eq!(tree.selected, PathSet::from([path("a/b")]));
        tree.set_expanded(a.clone(), false);
        assert!(tree.selected.is_empty());
        assert_eq!(tree.cursor_index(), Some(0));
        tree.set_expanded(a, true);
        assert_eq!(names(&tree), vec![("a", 0), ("b", 1), ("c", 2)]);
        tree.toggle_hidden();
        tree.select(3, Selection::Single);
        assert!(tree.selected.contains(&path(".secret")));
        tree.toggle_hidden();
        assert!(tree.selected.is_empty());
    }

    #[test]
    fn refresh_preserves_surviving_paths_and_prunes_removed_subtrees() {
        let mut tree = tree(vec![entry("a", Directory), entry("removed", Directory)]);
        tree.set_expanded(path("a"), true);
        tree.set_expanded(path("removed"), true);
        tree.set_expanded(path("removed/nested"), true);
        let (dir, contents) = listing("a", vec![entry("c", File), entry("d", File)]);
        tree.finish(dir, contents);
        tree.select_all();
        tree.refresh(vec![
            listing("", vec![entry("a", Directory)]),
            listing("a", vec![entry("c", File), entry("e", File)]),
        ]);
        assert_eq!(tree.expanded, PathSet::from([path("a")]));
        assert_eq!(tree.selected, PathSet::from([path("a"), path("a/c")]));
        assert_eq!(names(&tree), vec![("a", 0), ("c", 1), ("e", 1)]);
    }

    #[test]
    fn history_commits_successful_moves_and_discards_forward_on_a_new_branch() {
        let mut history = History::default();
        let a = Path::new("/root");
        let b = Path::new("/root/child");
        assert_eq!(history.target(a, Navigation::Back), None);
        assert_eq!(history.target(b, Navigation::Up), Some(a));
        history.commit(a.into(), Navigation::Open);
        assert_eq!(history.target(b, Navigation::Back), Some(a));
        history.commit(b.into(), Navigation::Back);
        assert_eq!(history.target(a, Navigation::Forward), Some(b));
        history.commit(a.into(), Navigation::Forward);
        history.commit(b.into(), Navigation::Back);
        history.commit(a.into(), Navigation::Up);
        assert_eq!(history.target(Path::new("/"), Navigation::Forward), None);
        assert_eq!(history.target(Path::new("/"), Navigation::Up), None);
    }

    /// `config/` listed and closed, `src/` listed and open, `var/` never listed.
    fn project() -> Tree {
        let mut tree = tree(vec![
            entry("config", Directory),
            entry("src", Directory),
            entry("var", Directory),
            entry("Engine.md", File),
            entry("notes.txt", File),
            entry(".nginx-old", File),
        ]);
        for (dir, contents) in [
            listing(
                "config",
                vec![
                    entry("sites", Directory),
                    entry("nginx.conf", File),
                    entry("tls.toml", File),
                ],
            ),
            listing("config/sites", vec![entry("shop", File)]),
            listing("src", vec![entry("main.rs", File), entry("ring.rs", File)]),
        ] {
            tree.finish(dir, contents);
        }
        tree.set_expanded(path("src"), true);
        tree
    }

    #[test]
    fn a_filter_shows_matches_in_listed_folders_and_what_they_are_in() {
        let mut tree = project();
        let before = names(&tree).len();
        tree.set_filter("NG");
        assert_eq!(
            names(&tree),
            [
                ("config", 0),
                ("nginx.conf", 1),
                ("src", 0),
                ("ring.rs", 1),
                ("Engine.md", 0)
            ]
        );
        assert_eq!(tree.matches(), 3);
        assert_eq!(tree.selected, PathSet::from([path("config/nginx.conf")]));
        assert!(tree.claim_loads().is_empty());
        tree.toggle_hidden();
        assert_eq!(tree.matches(), 4);
        tree.toggle_hidden();
        // A folder opened by hand shows all it holds, until the text changes.
        tree.set_expanded(path("config"), false);
        assert!(!names(&tree).contains(&("nginx.conf", 1)));
        assert_eq!(names(&tree)[0], ("config", 0));
        tree.set_expanded(path("config"), true);
        assert!(names(&tree).contains(&("tls.toml", 1)));
        tree.set_filter("ngi");
        assert_eq!(
            names(&tree),
            [("config", 0), ("nginx.conf", 1), ("Engine.md", 0)]
        );
        tree.set_filter("nothing here");
        assert!(tree.rows.is_empty() && tree.selected.is_empty());
        tree.set_filter("");
        // Closing it by hand and opening it again left it open.
        assert_eq!(names(&tree).len(), before + 3);
    }

    #[test]
    fn what_a_filter_hides_is_no_longer_selected() {
        let mut tree = project();
        tree.select_all();
        tree.set_filter("rs");
        assert_eq!(
            *tree.selected_paths(),
            ["src/main.rs", "src/ring.rs"].map(|name| path(name).to_path_buf())
        );
        tree.set_filter("");
        assert_eq!(tree.selected.len(), 2, "what was hidden stays out");
        // Folders kept for what they hold are not taken with a range, a box or
        // Select All, since they would take everything in them.
        tree.set_filter("ng");
        let matches = PathSet::from(["config/nginx.conf", "src/ring.rs", "Engine.md"].map(path));
        tree.select_all();
        assert_eq!(tree.selected, matches);
        tree.select(1, Selection::Single);
        tree.select(4, Selection::Range);
        assert_eq!(tree.selected, matches);
        tree.select_rows(Some((0, 4)), &PathSet::new(), Selection::Single);
        assert_eq!(tree.selected, matches);
        tree.replace_selection(PathSet::from(["notes.txt", "Engine.md"].map(path)));
        assert_eq!(tree.selected, PathSet::from([path("Engine.md")]));
        // One of them can still be chosen.
        tree.select(0, Selection::Single);
        assert_eq!(tree.selected, PathSet::from([path("config")]));
    }

    #[test]
    fn loaded_entries_can_be_revealed() {
        let mut tree = project();
        let found: Vec<_> = tree
            .loaded_entries()
            .map(|child| &*child.display_name)
            .collect();
        assert_eq!(
            found,
            [
                "config",
                "sites",
                "shop",
                "nginx.conf",
                "tls.toml",
                "src",
                "main.rs",
                "ring.rs",
                "var",
                "Engine.md",
                "notes.txt"
            ]
        );
        tree.set_filter("main");
        assert!(!tree.reveal(&path("var/log")));
        assert!(tree.filter().is_some());
        assert!(tree.reveal(&path("config/sites/shop")));
        assert!(tree.filter().is_none());
        assert_eq!(tree.selected, PathSet::from([path("config/sites/shop")]));
        assert_eq!(tree.cursor_index(), Some(2));
    }

    #[test]
    fn flattens_ten_thousand_entries_under_five_ms() {
        let mut entries: Vec<_> = (0..10_000)
            .map(|i| entry(&format!("archivo{i}"), File))
            .collect();
        entries.push(entry("a", Directory));
        let mut tree = tree(entries);
        tree.set_expanded(path("a"), true);
        tree.set_expanded(path("a/b"), true);
        tree.set_expanded(path("a/b/c"), true);
        for (dir, result) in [
            listing("a", vec![entry("b", Directory)]),
            listing("a/b", vec![entry("c", Directory)]),
            listing("a/b/c", vec![entry("child", File)]),
        ] {
            tree.finish(dir, result);
        }
        // Reuse the row allocation as during normal browsing. Take the median
        // to avoid failing due to an unrelated scheduler pause.
        let mut samples = [std::time::Duration::ZERO; 9];
        for sample in &mut samples {
            let start = Instant::now();
            tree.rebuild();
            *sample = start.elapsed();
            assert_eq!(tree.rows.len(), 10_004);
        }
        samples.sort_unstable();
        eprintln!(
            "10,004-row flatten median: {:.3} ms (min {:.3}, max {:.3})",
            samples[4].as_secs_f64() * 1000.0,
            samples[0].as_secs_f64() * 1000.0,
            samples[8].as_secs_f64() * 1000.0
        );
        assert!(samples[4].as_millis() < 5, "{samples:?}");
    }
}
