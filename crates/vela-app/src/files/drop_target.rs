use std::{
    ops::RangeInclusive,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// The pane root. The whole list is outlined.
    Root,
    /// The folder row and, when expanded, all its visible descendants.
    Folder {
        row: usize,
        block: RangeInclusive<usize>,
        expanded: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropTarget {
    pub folder: PathBuf,
    pub target: Target,
}

#[cfg(test)]
pub struct RowInfo<'a> {
    pub path: &'a Path,
    pub depth: usize,
    pub is_dir: bool,
    pub expanded: bool,
}

pub trait DropRow {
    fn path(&self) -> &Path;
    fn depth(&self) -> usize;
    fn is_dir(&self) -> bool;
    fn expanded(&self) -> bool;
}

impl DropRow for super::tree::Row {
    fn path(&self) -> &Path {
        self.path()
    }
    fn depth(&self) -> usize {
        self.depth
    }
    fn is_dir(&self) -> bool {
        self.entry()
            .is_some_and(|entry| entry.kind == vela_core::EntryKind::Directory)
    }
    fn expanded(&self) -> bool {
        self.expanded
    }
}

#[cfg(test)]
impl DropRow for RowInfo<'_> {
    fn path(&self) -> &Path {
        self.path
    }
    fn depth(&self) -> usize {
        self.depth
    }
    fn is_dir(&self) -> bool {
        self.is_dir
    }
    fn expanded(&self) -> bool {
        self.expanded
    }
}

/// `hovered` is the row under the pointer, or None below the rows.
/// `same_pane` distinguishes a move from an opposite-pane copy.
pub fn resolve<'a>(
    rows: &[impl DropRow],
    root: &Path,
    hovered: Option<usize>,
    mut dragged: impl Iterator<Item = &'a Path> + Clone,
    same_pane: bool,
) -> Option<DropTarget> {
    let folder = hovered.and_then(|index| {
        let row = &rows[index];
        if row.is_dir() {
            Some(index)
        } else if row.depth() > 0 {
            rows[..index]
                .iter()
                .rposition(|parent| parent.depth() < row.depth())
        } else {
            None
        }
    });
    let target = match folder {
        Some(index) => DropTarget {
            folder: rows[index].path().to_owned(),
            target: folder_target(rows, index),
        },
        None => DropTarget {
            folder: root.to_owned(),
            target: Target::Root,
        },
    };
    if same_pane
        && (dragged.clone().any(|path| target.folder.starts_with(path))
            || dragged.all(|path| path.parent() == Some(&target.folder)))
    {
        return None;
    }
    Some(target)
}

pub fn folder_target(rows: &[impl DropRow], row: usize) -> Target {
    let depth = rows[row].depth();
    let expanded = rows[row].expanded();
    let last = if expanded {
        row + rows[row + 1..]
            .iter()
            .take_while(|child| child.depth() > depth)
            .count()
    } else {
        row
    };
    Target::Folder {
        row,
        block: row..=last,
        expanded,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolve_at(hovered: Option<usize>, dragged: &[&str], same_pane: bool) -> Option<DropTarget> {
        let rows = [
            ("/root/closed", 0, true, false),
            ("/root/open", 0, true, true),
            ("/root/open/a", 1, false, false),
            ("/root/open/b", 1, false, false),
            ("/root/open/c", 1, false, false),
            ("/root/outer", 0, true, true),
            ("/root/outer/inner", 1, true, true),
            ("/root/outer/inner/a", 2, false, false),
            ("/root/file", 0, false, false),
        ]
        .map(|(path, depth, is_dir, expanded)| RowInfo {
            path: Path::new(path),
            depth,
            is_dir,
            expanded,
        });
        resolve(
            &rows,
            Path::new("/root"),
            hovered,
            dragged.iter().map(Path::new),
            same_pane,
        )
    }

    fn folder(path: &str, row: usize, last: usize, expanded: bool) -> Option<DropTarget> {
        Some(DropTarget {
            folder: path.into(),
            target: Target::Folder {
                row,
                block: row..=last,
                expanded,
            },
        })
    }

    fn root() -> Option<DropTarget> {
        Some(DropTarget {
            folder: "/root".into(),
            target: Target::Root,
        })
    }

    #[test]
    fn a_drop_goes_to_the_folder_under_it_or_the_root() {
        let open = || folder("/root/open", 1, 4, true);
        for (name, hovered, dragged, target) in [
            (
                "a closed folder",
                Some(0),
                "/root/file",
                folder("/root/closed", 0, 0, false),
            ),
            (
                "an open folder with its items",
                Some(1),
                "/root/file",
                open(),
            ),
            ("a file in an open folder", Some(3), "/root/file", open()),
            (
                "a file two levels down",
                Some(7),
                "/root/file",
                folder("/root/outer/inner", 6, 7, true),
            ),
            ("a file of the root", Some(8), "/root/open/a", root()),
            ("below the rows", None, "/root/open/a", root()),
        ] {
            assert_eq!(resolve_at(hovered, &[dragged], true), target, "{name}");
        }
    }

    #[test]
    fn a_move_that_changes_nothing_or_nests_a_folder_in_itself_is_refused() {
        let inner = || folder("/root/outer/inner", 6, 7, true);
        for (name, hovered, dragged, same_pane, target) in [
            ("onto itself", 5, &["/root/outer"][..], true, None),
            ("into its own child", 6, &["/root/outer"], true, None),
            (
                "all from that folder",
                1,
                &["/root/open/a", "/root/open/c"],
                true,
                None,
            ),
            (
                "one from elsewhere",
                1,
                &["/root/open/a", "/root/file"],
                true,
                folder("/root/open", 1, 4, true),
            ),
            // In the other pane the same path is another file.
            (
                "other pane, the same folder",
                8,
                &["/root/file"],
                false,
                root(),
            ),
            (
                "other pane, the same path",
                6,
                &["/root/outer"],
                false,
                inner(),
            ),
        ] {
            let got = resolve_at(Some(hovered), dragged, same_pane);
            assert_eq!(got, target, "{name}");
        }
    }
}
