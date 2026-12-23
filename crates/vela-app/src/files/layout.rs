//! Shared Files preferences and the resize handles. A drag previews the new
//! widths and saves once on release.

use vela_core::settings::{ColumnWidths, FilePaneSettings, FilesSettings, SortColumn};

#[derive(Default)]
pub struct FileLayout {
    pub settings: FilesSettings,
    /// Bumped whenever the settings should be saved.
    pub commit: u64,
    /// The columns each pane shows (left, right) and the free name width.
    pub columns: [([bool; 4], f32); 2],
    pub drag: Option<Drag>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Target {
    Split,
    Column(bool, SortColumn),
    /// The top edge of the dock.
    Dock,
}

pub struct Drag {
    pub target: Target,
    initial: f32,
    /// The Files view's width, for the split, or how high the dock may get.
    width: f32,
    columns: [bool; 4],
    maximum: f32,
}

impl FileLayout {
    /// While a column of this pane is resized, its visible columns stay as
    /// they were when the drag started.
    pub fn visible_columns(&self, left: bool) -> Option<[bool; 4]> {
        self.drag.as_ref().and_then(|d| match d.target {
            Target::Column(side, _) if side == left => Some(d.columns),
            _ => None,
        })
    }

    pub fn pane(&self, left: bool) -> FilePaneSettings {
        if left {
            self.settings.left
        } else {
            self.settings.right
        }
    }

    pub fn pane_mut(&mut self, left: bool) -> &mut FilePaneSettings {
        if left {
            &mut self.settings.left
        } else {
            &mut self.settings.right
        }
    }

    fn value(&self, target: Target) -> f32 {
        match target {
            Target::Split => self.settings.split_ratio,
            Target::Dock => self.settings.dock_height,
            Target::Column(left, column) => width(self.pane(left).widths, column),
        }
    }

    fn set(&mut self, target: Target, value: f32) {
        match target {
            Target::Split => self.settings.split_ratio = value,
            Target::Dock => self.settings.dock_height = value,
            Target::Column(left, column) => {
                let widths = &mut self.pane_mut(left).widths;
                match column {
                    SortColumn::Size => widths.size = value,
                    SortColumn::Modified => widths.modified = value,
                    SortColumn::Permissions => widths.permissions = value,
                    SortColumn::Owner => widths.owner = value,
                    SortColumn::Name => {}
                }
            }
        }
        self.settings = self.settings.clamped();
    }

    /// A press on a handle. `width` is the Files view's width, or how high the
    /// dock may get.
    pub fn begin(&mut self, target: Target, width: f32) {
        self.drag = Some(Drag {
            target,
            // The window may show less of the dock than is saved.
            initial: match target {
                Target::Dock => self.value(target).min(width),
                _ => self.value(target),
            },
            width,
            columns: match target {
                Target::Column(left, _) => self.columns[left as usize].0,
                _ => [false; 4],
            },
            maximum: match target {
                Target::Column(left, _) => self.value(target) + self.columns[left as usize].1,
                Target::Dock => width,
                _ => f32::MAX,
            },
        });
    }

    /// The pointer moved `dx` points since the press, or down for the dock.
    pub fn move_by(&mut self, dx: f32) {
        if let Some(drag) = &self.drag {
            let value = match drag.target {
                Target::Split => drag.initial + dx / drag.width.max(1.),
                // Metadata handles sit on the left edge of right-anchored columns.
                Target::Column(..) | Target::Dock => (drag.initial - dx).min(drag.maximum),
            };
            self.set(drag.target, value);
        }
    }

    /// The press ended: save when the value changed.
    pub fn end(&mut self, dx: f32) {
        self.move_by(dx);
        let changed = self
            .drag
            .as_ref()
            .is_some_and(|d| self.value(d.target) != d.initial);
        self.drag = None;
        if changed {
            self.commit = self.commit.wrapping_add(1);
        }
    }

    /// A double click resets the default.
    pub fn reset(&mut self, target: Target) {
        self.drag = None;
        self.set(
            target,
            match target {
                Target::Split => 0.5,
                Target::Dock => FilesSettings::DOCK_HEIGHT,
                Target::Column(_, column) => width(ColumnWidths::default(), column),
            },
        );
        self.commit = self.commit.wrapping_add(1);
    }

    /// A click on a column header: sort by it, or flip the direction.
    pub fn sort_by(&mut self, left: bool, column: SortColumn) {
        let current = &mut self.pane_mut(left).sort;
        *current = vela_core::settings::FileSort {
            column,
            descending: current.column == column && !current.descending,
        };
        self.commit = self.commit.wrapping_add(1);
    }
}

pub fn width(widths: ColumnWidths, column: SortColumn) -> f32 {
    match column {
        SortColumn::Size => widths.size,
        SortColumn::Modified => widths.modified,
        SortColumn::Permissions => widths.permissions,
        SortColumn::Owner => widths.owner,
        SortColumn::Name => 0.,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_drag_freezes_visibility_and_limits_growth() {
        let mut layout = FileLayout {
            drag: Some(Drag {
                target: Target::Column(true, SortColumn::Size),
                initial: 65.,
                width: 0.,
                columns: [true, true, false, false],
                maximum: 85.,
            }),
            ..Default::default()
        };
        layout.move_by(-200.);
        assert_eq!(layout.settings.left.widths.size, 85.);
        assert_eq!(
            layout.visible_columns(true),
            Some([true, true, false, false])
        );
        assert_eq!(layout.visible_columns(false), None);
        layout.move_by(100.);
        assert_eq!(layout.settings.left.widths.size, 48.);
        assert_eq!(
            layout.visible_columns(true),
            Some([true, true, false, false])
        );
        layout.drag = None;
        assert_eq!(layout.visible_columns(true), None);
    }

    #[test]
    fn split_drag_clamps_saves_on_release_and_double_click_resets() {
        let mut layout = FileLayout::default();
        layout.settings = layout.settings.clamped();
        layout.begin(Target::Split, 1000.);
        layout.move_by(100.);
        assert!((layout.settings.split_ratio - 0.6).abs() < 1e-6);
        assert_eq!(layout.commit, 0, "dragging previews without saving");
        layout.end(900.);
        assert_eq!(layout.settings.split_ratio, 0.85);
        assert_eq!(layout.commit, 1);
        layout.begin(Target::Split, 1000.);
        layout.end(0.);
        assert_eq!(layout.commit, 1, "an unchanged release does not save");
        layout.reset(Target::Split);
        assert_eq!(layout.settings.split_ratio, 0.5);
        assert_eq!(layout.commit, 2);
    }

    #[test]
    fn header_clicks_sort_then_flip() {
        let mut layout = FileLayout::default();
        layout.sort_by(false, SortColumn::Size);
        assert_eq!(layout.settings.right.sort.column, SortColumn::Size);
        assert!(!layout.settings.right.sort.descending);
        layout.sort_by(false, SortColumn::Size);
        assert!(layout.settings.right.sort.descending);
        layout.sort_by(false, SortColumn::Name);
        assert!(!layout.settings.right.sort.descending);
        assert_eq!(layout.settings.left.sort, Default::default());
    }
}
