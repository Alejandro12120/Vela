//! A file pane, local or remote: vela-core listings and vela-app's metadata
//! formatting, drawn with Rune `virtual_rows`.
//!
//! Click selects, Shift+click extends, Ctrl+click toggles; Up/Down/Home/End/
//! PageUp/PageDown move (Shift extends), Ctrl+A selects all, Ctrl+C offers the
//! files on the clipboard, and dragging selected rows out of the window offers
//! their paths as a copy only.

use std::{
    borrow::Cow,
    cmp::Ordering,
    path::{Path, PathBuf},
    time::SystemTime,
};

use gpui::SharedString;
use rune::{
    ClipboardOffer, Cursor, DragItem, DragOutcome, El, GrowthSpec, Key, KeyEvent, ScrollSpec, Tx,
    col, el, icon, row, text,
};

use crate::{
    App,
    file_metadata::{CalendarDay, modified, size_shared},
    icons,
    theme::Theme,
};

/// Vela's file row height (`pane.rs` `ROW_HEIGHT`).
pub const ROW_H: f32 = 25.0;
const SIZE_W: f32 = 65.0;
const MODIFIED_W: f32 = 122.0;
const HEADER_H: f32 = 28.0;
pub const LIST_KEY: &str = "files-list";

/// Which pane: the local one, or the remote one of `crate::remote`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Side {
    #[default]
    Local,
    Remote,
}

impl Side {
    pub fn list_key(self) -> &'static str {
        match self {
            Side::Local => LIST_KEY,
            Side::Remote => "remote-list",
        }
    }

    fn prefix(self) -> &'static str {
        match self {
            Side::Local => "f/",
            Side::Remote => "r/",
        }
    }

    fn pane(self, s: &App) -> &FilesPane {
        match (self, &s.remote) {
            (Side::Remote, Some(remote)) => &remote.pane,
            _ => &s.files,
        }
    }

    fn pane_mut(self, s: &mut App) -> &mut FilesPane {
        match (self, &mut s.remote) {
            (Side::Remote, Some(remote)) => &mut remote.pane,
            _ => &mut s.files,
        }
    }
}

pub struct Row {
    pub name: String,
    pub path: PathBuf,
    pub dir: bool,
    pub size: SharedString,
    pub modified: SharedString,
    pub key: String,
}

#[derive(Default)]
pub struct FilesPane {
    pub side: Side,
    pub root: PathBuf,
    pub rows: Vec<Row>,
    pub selected: Vec<bool>,
    pub anchor: Option<usize>,
    pub cursor: Option<usize>,
    pub error: Option<String>,
    pub dragging: bool,
    pub notice: Option<String>,
    pub page: usize,
}

// copied from crates/vela-app/src/tree.rs (`natural_cmp`), unchanged.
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

impl FilesPane {
    pub fn open(root: &Path) -> Self {
        match vela_core::local::list_dir(root) {
            Ok(entries) => Self::from_entries(root, entries, Side::Local),
            Err(error) => Self {
                root: root.to_owned(),
                error: Some(format!("Couldn't open {}: {error}", root.display())),
                ..Self::default()
            },
        }
    }

    /// A pane over a listing; remote paths join with `/` on every platform.
    pub fn from_entries(root: &Path, entries: Vec<vela_core::Entry>, side: Side) -> Self {
        let today = CalendarDay::from(SystemTime::now());
        let mut rows: Vec<(String, Row)> = entries
            .into_iter()
            .map(|entry| {
                let name = entry.name.to_string_lossy().into_owned();
                let dir = entry.is_directory();
                let path = match side {
                    Side::Local => root.join(&entry.name),
                    Side::Remote => vela_core::path::join_remote(root, &entry.name),
                };
                let row = Row {
                    path,
                    dir,
                    size: size_shared(&entry),
                    modified: modified(entry.mtime, today),
                    key: format!("{}{name}", side.prefix()),
                    name: name.clone(),
                };
                (name.to_lowercase(), row)
            })
            .collect();
        // Folders first, then natural, case-insensitive names (docs/FILES.md).
        rows.sort_unstable_by(|(ka, a), (kb, b)| {
            b.dir
                .cmp(&a.dir)
                .then_with(|| natural_cmp(ka.as_bytes(), kb.as_bytes()))
                .then_with(|| a.name.cmp(&b.name))
        });
        let rows: Vec<Row> = rows.into_iter().map(|(_, row)| row).collect();
        Self {
            side,
            root: root.to_owned(),
            selected: vec![false; rows.len()],
            rows,
            page: 20,
            ..Self::default()
        }
    }

    pub fn selected_paths(&self) -> Vec<PathBuf> {
        self.rows
            .iter()
            .zip(&self.selected)
            .filter(|(_, on)| **on)
            .map(|(row, _)| row.path.clone())
            .collect()
    }

    pub fn selection_count(&self) -> usize {
        self.selected.iter().filter(|on| **on).count()
    }

    fn select_only(&mut self, index: usize) {
        self.selected.iter_mut().for_each(|on| *on = false);
        if let Some(on) = self.selected.get_mut(index) {
            *on = true;
        }
        self.anchor = Some(index);
        self.cursor = Some(index);
    }

    fn select_range(&mut self, to: usize) {
        let from = self.anchor.unwrap_or(to);
        let (lo, hi) = (from.min(to), from.max(to));
        for (index, on) in self.selected.iter_mut().enumerate() {
            *on = (lo..=hi).contains(&index);
        }
        self.cursor = Some(to);
    }

    /// Click semantics from docs/FILES.md: plain selects, Shift extends from
    /// the anchor, Ctrl (Cmd on macOS) toggles.
    pub fn click(&mut self, index: usize, shift: bool, toggle: bool) {
        if index >= self.rows.len() {
            return;
        }
        if shift {
            self.select_range(index);
        } else if toggle {
            self.selected[index] = !self.selected[index];
            self.anchor = Some(index);
            self.cursor = Some(index);
        } else {
            self.select_only(index);
        }
    }

    /// Moves the cursor for a navigation key; returns the row to reveal.
    pub fn navigate(&mut self, key: &Key, shift: bool) -> Option<usize> {
        let last = self.rows.len().checked_sub(1)?;
        let current = self.cursor;
        let next = match key {
            Key::Up => current.map_or(last, |c| c.saturating_sub(1)),
            Key::Down => current.map_or(0, |c| (c + 1).min(last)),
            Key::Home => 0,
            Key::End => last,
            Key::PageUp => current.map_or(0, |c| c.saturating_sub(self.page)),
            Key::PageDown => current.map_or(0, |c| (c + self.page).min(last)),
            _ => return None,
        };
        if shift {
            if self.anchor.is_none() {
                self.anchor = current.or(Some(next));
            }
            self.select_range(next);
        } else {
            self.select_only(next);
        }
        Some(next)
    }

    pub fn select_all(&mut self) {
        self.selected.iter_mut().for_each(|on| *on = true);
    }

    /// The clipboard offer for the selection: `text/uri-list` (Rune's
    /// `ClipboardOffer::files`), the GNOME and KDE copy markers Vela's Linux
    /// pasteboard writes, and the paths as plain text.
    pub fn clipboard_offer(&self) -> Option<ClipboardOffer> {
        let paths = self.selected_paths();
        if paths.is_empty() {
            return None;
        }
        let text = paths
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let offer = ClipboardOffer::new().files(paths);
        let uris = offer.resolve("text/uri-list")?;
        let gnome = format!(
            "copy\n{}",
            String::from_utf8_lossy(&uris)
                .trim_end()
                .replace("\r\n", "\n")
        );
        Some(
            offer
                .mime("x-special/gnome-copied-files", gnome.into_bytes())
                .mime("application/x-kde-cutselection", b"0".to_vec())
                .text(text),
        )
    }

    /// What dragging row `index` out of the window carries: the selection
    /// when the row is selected, otherwise just that row. Copy only: Vela never
    /// lets another app move its originals.
    pub fn drag_item(&self, index: usize) -> Option<DragItem> {
        let mut rows = self.drag_rows(index).peekable();
        rows.peek()?;
        let item = rows.fold(DragItem::new(), |item, row| item.file(&row.path));
        debug_assert!(!item.allows_move());
        Some(item)
    }

    /// The rows a drag from row `index` carries.
    pub fn drag_rows(&self, index: usize) -> impl Iterator<Item = &Row> {
        let whole = self.selected.get(index).copied().unwrap_or(false);
        self.rows
            .iter()
            .enumerate()
            .filter(move |(i, _)| {
                if whole {
                    self.selected[*i]
                } else {
                    *i == index
                }
            })
            .map(|(_, row)| row)
    }
}

fn row_index(pane: &FilesPane, key: &str) -> Option<usize> {
    pane.rows.iter().position(|row| row.key == key)
}

fn file_row(s: &App, side: Side, i: usize, t: &Theme) -> El {
    let pane = side.pane(s);
    let entry = &pane.rows[i];
    let selected = pane.selected.get(i).copied().unwrap_or(false);
    let key = entry.key.clone();
    let drag_key = key.clone();
    let icon_el = icon(
        if entry.dir {
            &icons::FOLDER
        } else {
            &icons::FILE
        },
        14.0,
    )
    .color(if entry.dir {
        t.accent
    } else {
        t.secondary_text
    });
    let mut r = row()
        .h(ROW_H)
        .w_full()
        .px(8.0)
        .gap(6.0)
        .items_center()
        .radius(6.0)
        .role("row")
        .label(entry.name.as_str())
        .child(icon_el)
        .child(
            text(entry.name.as_str())
                .font(crate::type_::BODY)
                .color(t.text)
                .truncate()
                .grow(1.0),
        )
        .child(
            text(entry.size.as_str())
                .font(crate::type_::META)
                .color(t.secondary_text)
                .w(SIZE_W)
                .align(rune::Align::End)
                .truncate(),
        )
        .child(
            text(entry.modified.as_str())
                .font(crate::type_::META)
                .color(t.secondary_text)
                .w(MODIFIED_W)
                .pl(12.0)
                .truncate(),
        )
        .on_press(move |s: &mut App, tx: &mut Tx| {
            let pane = side.pane_mut(s);
            if let Some(index) = row_index(pane, &key) {
                let mods = tx.mods();
                pane.click(index, mods.shift, mods.cmd);
                tx.focus(side.list_key(), false);
            }
        })
        .drag_out(move |s: &App| {
            let index = row_index(side.pane(s), &drag_key)?;
            match (side, &s.remote) {
                (Side::Remote, Some(remote)) => remote.drag_item(index),
                _ => s.files.drag_item(index),
            }
        })
        .on_drag_start(move |s: &mut App, _| side.pane_mut(s).dragging = true)
        .on_drag_end(move |s: &mut App, outcome: DragOutcome, _| {
            let pane = side.pane_mut(s);
            pane.dragging = false;
            crate::dev::log(format!("Drag out: {side:?} {outcome:?}"));
            pane.notice = Some(format!("Drag ended: {outcome:?}"));
        })
        .cursor(Cursor::Default);
    r = if selected {
        r.fill(t.selection)
    } else {
        r.hover(t.hover)
    };
    if pane.dragging && selected {
        r = r.opacity(0.5);
    }
    r
}

fn header(t: &Theme) -> El {
    let label = |name: &str| text(name).font(crate::type_::META).color(t.secondary_text);
    row()
        .h(HEADER_H)
        .px(16.0)
        .gap(6.0)
        .items_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(el().w(14.0))
        .child(label("Name").grow(1.0))
        .child(label("Size").w(SIZE_W).align(rune::Align::End))
        .child(label("Modified").w(MODIFIED_W).pl(12.0))
}

pub fn view(s: &App, side: Side, t: &Theme) -> El {
    let pane = side.pane(s);
    let count = pane.rows.len();
    let title = match (side, &s.remote) {
        (Side::Remote, Some(remote)) if pane.root.as_os_str().is_empty() => {
            format!("Connecting to {}…", remote.name)
        }
        _ => pane.root.display().to_string(),
    };
    let status = match (pane.selection_count(), &pane.notice) {
        (_, Some(notice)) => notice.clone(),
        (0, None) => format!("{count} items"),
        (n, None) => format!("{n} of {count} selected"),
    };
    let path_bar = row()
        .h(40.0)
        .px(16.0)
        .gap(8.0)
        .items_center()
        .child(icon(&icons::FOLDER_OPEN, 16.0).color(t.secondary_text))
        .child(
            text(title)
                .font(crate::type_::BODY_MEDIUM)
                .color(t.text)
                .truncate_head()
                .grow(1.0),
        )
        .child(
            text(status)
                .key(match side {
                    Side::Local => "files-status",
                    Side::Remote => "remote-status",
                })
                .font(crate::type_::META)
                .color(t.secondary_text),
        );
    let list: El = match &pane.error {
        Some(error) => col().grow(1.0).center().child(
            text(error.as_str())
                .font(crate::type_::BODY)
                .color(t.secondary_text),
        ),
        None if count == 0 => col().grow(1.0).center().child(
            text(if pane.root.as_os_str().is_empty() {
                "Connecting…"
            } else {
                "This folder is empty"
            })
            .font(crate::type_::BODY)
            .color(t.secondary_text),
        ),
        None => {
            let theme = *t;
            col()
                .key(side.list_key())
                .role("listbox")
                .label(match side {
                    Side::Local => "Local files",
                    Side::Remote => "Remote files",
                })
                .focusable(true)
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .on_key(move |s: &mut App, ev: &KeyEvent, tx: &mut Tx| list_key(s, side, ev, tx))
                .child(
                    col()
                        .key(match side {
                            Side::Local => "files-rows",
                            Side::Remote => "remote-rows",
                        })
                        .px(8.0)
                        .py(4.0)
                        .growth(GrowthSpec::default())
                        .virtual_rows(
                            count,
                            ROW_H,
                            move |s: &App, i| Cow::Borrowed(side.pane(s).rows[i].key.as_str()),
                            move |s: &App, i| file_row(s, side, i, &theme),
                        ),
                )
        }
    };
    col()
        .key(match side {
            Side::Local => "files",
            Side::Remote => "remote",
        })
        .grow(1.0)
        .w(0.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .child(path_bar)
        .child(header(t))
        .child(list)
}

fn list_key(s: &mut App, side: Side, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let pane = side.pane_mut(s);
    pane.notice = None;
    if ev.is_command('a') && !ev.mods.shift {
        pane.select_all();
        return true;
    }
    if ev.is_command('c') && !ev.mods.shift && side == Side::Local {
        if let Some(offer) = pane.clipboard_offer() {
            let n = pane.selection_count();
            crate::dev::log(format!("Files copy: {n} paths"));
            tx.copy_formats(offer);
            pane.notice = Some(format!("Copied {n} item{}", if n == 1 { "" } else { "s" }));
        }
        return true;
    }
    match pane.navigate(&ev.key, ev.mods.shift) {
        Some(index) => {
            let key = pane.rows[index].key.clone();
            tx.scroll_into_view(key);
            true
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(n: usize) -> (tempfile::TempDir, FilesPane) {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..n {
            std::fs::write(dir.path().join(format!("file-{i}.txt")), b"x").unwrap();
        }
        std::fs::create_dir(dir.path().join("Folder")).unwrap();
        let pane = FilesPane::open(dir.path());
        (dir, pane)
    }

    #[test]
    fn folders_first_then_natural_names() {
        let (_dir, pane) = pane(12);
        let names: Vec<_> = pane.rows.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(names[0], "Folder");
        assert_eq!(&names[1..4], ["file-0.txt", "file-1.txt", "file-2.txt"]);
        assert_eq!(names[11], "file-10.txt");
    }

    #[test]
    fn click_shift_and_ctrl_selection() {
        let (_dir, mut pane) = pane(10);
        pane.click(2, false, false);
        pane.click(5, true, false);
        assert_eq!(pane.selection_count(), 4);
        pane.click(3, false, true);
        assert_eq!(pane.selection_count(), 3);
        pane.click(7, false, false);
        assert_eq!(pane.selection_count(), 1);
        assert_eq!(pane.navigate(&Key::Down, true), Some(8));
        assert_eq!(pane.selection_count(), 2);
        assert_eq!(pane.navigate(&Key::End, false), Some(10));
        assert_eq!(pane.navigate(&Key::Home, false), Some(0));
    }

    #[test]
    fn clipboard_offer_and_drag_are_copy_only_file_urls() {
        let (dir, mut pane) = pane(3);
        pane.click(1, false, false);
        pane.click(2, true, false);
        let offer = pane.clipboard_offer().unwrap();
        let uris = String::from_utf8(offer.resolve("text/uri-list").unwrap()).unwrap();
        assert_eq!(uris.lines().count(), 2);
        assert!(uris.starts_with("file://"));
        assert!(
            offer
                .resolve_text()
                .unwrap()
                .contains(&dir.path().display().to_string())
        );
        let gnome =
            String::from_utf8(offer.resolve("x-special/gnome-copied-files").unwrap()).unwrap();
        assert!(gnome.starts_with("copy\nfile://"));
        let item = pane.drag_item(1).unwrap();
        assert_eq!(item.paths().len(), 2);
        assert!(!item.allows_move());
        // An unselected row drags only itself.
        assert_eq!(pane.drag_item(0).unwrap().paths().len(), 1);
    }
}
