//! Dragging staged remote files on Linux.
//!
//! On Wayland a drag can only leave the window as a native drag started from
//! the button press. Rune runs its in-app payload drag as a native drag of
//! its own, with a private type no other app reads, and that uses up the
//! press. So a selection whose files are already staged starts as the file
//! drag itself, offering a copy only, and the panes here recognise it as
//! theirs: the same chip, targets, spring-loading, edge scrolling and drop
//! as the payload drag, which still carries everything else.

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use rune::{El, Tx, el};

use super::{Files, pane::ROW_HEIGHT, view::FileDrag};
use crate::{icons::IconName, theme::Theme};

/// Whether staged remote files start as a native drag.
pub const NATIVE_DRAG: bool = cfg!(target_os = "linux");

/// Rune's edge scrolling for payload drags (`DragAutoScroll`'s defaults).
const EDGE: f32 = 48.;
const SPEED: f32 = 900.;

/// How long a finished drag still counts as ours. Rune may report its end, or
/// the pointer coming back, before it delivers the drop.
const DROP_GRACE: Duration = Duration::from_secs(1);

pub struct NativeDrag {
    pub drag: FileDrag,
    label: String,
    icon: IconName,
    /// The staged copies the drag carries, as they come back over a pane.
    staged: Vec<PathBuf>,
    /// The pointer in the Files view, while the drag is over it.
    point: Option<(f32, f32)>,
    /// The list under the drag and the pointer's height in it.
    over: Option<(u64, f32)>,
    frame: Instant,
    ended: Option<Instant>,
}

impl Files {
    /// The native drag of `drag`'s staged copies started.
    pub fn begin_native_drag(&mut self, drag: FileDrag, label: String, icon: IconName) {
        let staged = self
            .pane(drag.pane)
            .map(|pane| pane.staged_paths(&drag.paths))
            .unwrap_or_default();
        for pane in self.panes_mut() {
            pane.dragging = true;
            pane.native_drag = true;
        }
        self.native_drag = Some(NativeDrag {
            drag,
            label,
            icon,
            staged,
            point: None,
            over: None,
            frame: Instant::now(),
            ended: None,
        });
    }

    /// The native drag ended, wherever it was dropped. A drop on one of these
    /// panes may still be on its way.
    pub fn end_native_drag(&mut self) {
        if let Some(native) = self.native_drag.as_mut()
            && native.ended.is_none()
        {
            native.ended = Some(Instant::now());
            self.end_drag();
        }
    }

    /// The native drag, while it lasts.
    fn active_native_drag(&mut self) -> Option<&mut NativeDrag> {
        self.native_drag
            .as_mut()
            .filter(|native| native.ended.is_none())
    }

    pub fn dragging_natively(&self) -> bool {
        self.native_drag
            .as_ref()
            .is_some_and(|native| native.ended.is_none())
    }

    pub fn end_drag(&mut self) {
        for pane in self.panes_mut() {
            pane.dragging = false;
            pane.native_drag = false;
            pane.drop_target = None;
            pane.spring = None;
        }
    }

    /// Whether files dragged over the window are the ones being dragged out
    /// of it.
    pub fn is_own_drag(&self, paths: &[PathBuf]) -> bool {
        self.native_drag.as_ref().is_some_and(|native| {
            native
                .ended
                .is_none_or(|ended| ended.elapsed() < DROP_GRACE)
                && !paths.is_empty()
                && paths.iter().all(|path| native.staged.contains(path))
        })
    }

    /// The native drag is over pane `id`'s list at height `y`, or left it.
    pub fn native_hover(&mut self, id: u64, y: Option<f32>, tx: &mut Tx) {
        let Some(native) = self.active_native_drag() else {
            return;
        };
        match y {
            Some(y) => {
                if native.over.is_none_or(|(over, _)| over != id) {
                    native.frame = Instant::now();
                }
                native.over = Some((id, y));
            }
            // Another list may already have taken the drag.
            None if native.over.is_some_and(|(over, _)| over == id) => native.over = None,
            None => {}
        }
        let drag = native.drag.clone();
        self.drag_over(id, y, &drag, tx);
        // Starts the edge scrolling and the spring.
        tx.wake_after(Duration::ZERO);
    }

    /// A drag from one of these panes is over pane `id`'s list.
    pub fn drag_over(&mut self, id: u64, y: Option<f32>, drag: &FileDrag, tx: &mut Tx) {
        let accepted = drag.pane == id || self.other(id) == Some(drag.pane);
        if let Some(pane) = self.pane_mut(id) {
            let y = y.filter(|_| accepted).map(|y| y + pane.scroll_y);
            pane.drag_hover(y, &drag.paths, drag.pane == id);
            if let Some(left) = pane.spring_tick(tx) {
                tx.wake_after(left);
            }
        }
    }

    /// The native drag was dropped on pane `id`'s list at height `y`.
    pub fn native_drop(&mut self, id: u64, y: Option<f32>, tx: &mut Tx) {
        let Some(NativeDrag { drag, .. }) = self.native_drag.take() else {
            return;
        };
        self.drag_over(id, y, &drag, tx);
        self.drop_files(id, &drag);
        self.end_drag();
    }

    /// Follows the drag over the Files view, for the chip.
    pub fn native_moved(&mut self, point: Option<(f32, f32)>) {
        if let Some(native) = self.active_native_drag() {
            native.point = point;
        }
    }

    /// Scrolls the list while the drag holds near its top or bottom edge.
    /// Returns whether it wants another frame.
    pub fn native_drag_frame(&mut self, tx: &mut Tx) -> bool {
        let Some(native) = self.active_native_drag() else {
            return false;
        };
        let Some((id, y)) = native.over else {
            return false;
        };
        let dt = native.frame.elapsed().as_secs_f32().min(0.05);
        native.frame = Instant::now();
        let drag = native.drag.clone();
        let Some(pane) = self.pane_mut(id) else {
            return false;
        };
        let velocity = edge_velocity(y, pane.list_height);
        if velocity == 0. {
            return false;
        }
        let max = (ROW_HEIGHT * pane.tree.rows.len() as f32 - pane.list_height).max(0.);
        let next = (pane.scroll_y + velocity * dt).clamp(0., max);
        if next == pane.scroll_y {
            return false;
        }
        pane.scroll_y = next;
        tx.scroll_to_instant(pane.scroll_key(), 0., next);
        self.drag_over(id, Some(y), &drag, tx);
        true
    }

    /// The chip under the pointer while the native drag is over the view. The
    /// drag's own picture is empty, as GPUI's was outside the window.
    pub fn native_chip(&self, t: &Theme) -> Option<El> {
        let native = self
            .native_drag
            .as_ref()
            .filter(|native| native.ended.is_none())?;
        let (x, y) = native.point?;
        Some(
            el().key("native-drag-chip")
                .absolute(x, y)
                .child(super::view::drag_chip(&native.label, native.icon, t))
                .inert(),
        )
    }
}

/// Points per second to scroll with the pointer at `y` in a list `height`
/// high.
fn edge_velocity(y: f32, height: f32) -> f32 {
    let zone = EDGE.min(height / 3.);
    if zone <= 0. {
        0.
    } else if y < zone {
        -((zone - y) / zone).min(1.) * SPEED
    } else if y > height - zone {
        ((y - height + zone) / zone).min(1.) * SPEED
    } else {
        0.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edge_scrolling_speeds_up_towards_the_edges() {
        assert_eq!(edge_velocity(0., 400.), -SPEED);
        assert_eq!(edge_velocity(24., 400.), -SPEED / 2.);
        assert_eq!(edge_velocity(48., 400.), 0.);
        assert_eq!(edge_velocity(200., 400.), 0.);
        assert_eq!(edge_velocity(352., 400.), 0.);
        assert_eq!(edge_velocity(400., 400.), SPEED);
        // The zones never cover a short list.
        assert_eq!(edge_velocity(30., 60.), 0.);
        assert_eq!(edge_velocity(0., 0.), 0.);
    }
}
