//! The selection box: GPUI's `pane_marquee.rs`. The list's `on_drag` gives
//! points in the list's own coordinates; the start is kept in content
//! coordinates so it stays put while the list scrolls under it.

use std::time::Instant;

use rune::Tx;

use super::{
    pane::{Pane, ROW_HEIGHT},
    source::Side,
    tree::{PathSet, Selection},
};
use crate::dev;

/// Autoscroll speed per unit of distance into the 24 px edge band.
const EDGE: f32 = 24.;
const SPEED: f32 = 300.;

pub struct Marquee {
    pub frozen_end: Option<(f32, f32)>,
    /// Content coordinates; fixed while scrolling.
    pub start: (f32, f32),
    /// List coordinates.
    pub pointer: (f32, f32),
    base: PathSet,
    mode: Selection,
    pub active: bool,
    last_edges: Option<(usize, usize)>,
    frame: Instant,
    /// The press was on a row, which a release without movement selects.
    row: Option<usize>,
    clicks: u32,
}

impl Pane {
    fn content_point(&self, (x, y): (f32, f32)) -> (f32, f32) {
        (x, y + self.scroll_y)
    }

    /// A press on the list at `point` (list coordinates).
    pub fn begin_marquee(&mut self, point: (f32, f32), mode: Selection, clicks: u32, tx: &mut Tx) {
        if self.rename.is_some() || self.menu.is_some() {
            return;
        }
        tx.focus(self.list_key(), false);
        let start = self.content_point(point);
        let index = (start.1 / ROW_HEIGHT).floor();
        let row =
            (index >= 0. && (index as usize) < self.tree.rows.len()).then_some(index as usize);
        self.marquee = Some(Marquee {
            frozen_end: None,
            start,
            pointer: point,
            base: self.tree.selected.clone(),
            mode,
            active: false,
            last_edges: Some((usize::MAX, usize::MAX)),
            frame: Instant::now(),
            row,
            clicks,
        });
    }

    pub fn move_marquee(&mut self, point: (f32, f32), tx: &mut Tx) {
        let content = self.content_point(point);
        let Some(m) = self.marquee.as_mut() else {
            return;
        };
        m.pointer = point;
        if !m.active && ((content.0 - m.start.0).powi(2) + (content.1 - m.start.1).powi(2)) >= 16. {
            m.active = true;
            m.frame = Instant::now();
            self.update_marquee();
            tx.wake_after(std::time::Duration::from_millis(16));
        } else if m.active {
            self.update_marquee();
        }
    }

    fn update_marquee(&mut self) {
        let Some(m) = self.marquee.as_ref() else {
            return;
        };
        let end = m
            .frozen_end
            .unwrap_or_else(|| self.content_point(m.pointer));
        let height = ROW_HEIGHT * self.tree.rows.len() as f32;
        let edges = if self.tree.rows.is_empty()
            || m.start.1.min(end.1) >= height
            || m.start.1.max(end.1) < 0.
        {
            None
        } else {
            Some((
                (m.start.1.max(0.) / ROW_HEIGHT) as usize,
                (end.1.max(0.) / ROW_HEIGHT) as usize,
            ))
        };
        let m = self.marquee.as_mut().unwrap();
        if edges != m.last_edges {
            self.tree.select_rows(edges, &m.base, m.mode);
            m.last_edges = edges;
        }
    }

    /// Scrolls while the box's pointer sits near the top or bottom edge.
    /// Returns whether it wants another frame.
    pub fn marquee_frame(&mut self, tx: &mut Tx) -> bool {
        let rows = self.tree.rows.len() as f32;
        let height = self.list_height;
        let Some(m) = self
            .marquee
            .as_mut()
            .filter(|m| m.active && m.frozen_end.is_none())
        else {
            return false;
        };
        let dt = m.frame.elapsed().as_secs_f32().min(0.05);
        m.frame = Instant::now();
        let y = m.pointer.1;
        let velocity = if y < EDGE {
            -((EDGE - y) / EDGE).clamp(0., 3.) * SPEED
        } else if y > height - EDGE {
            ((y - height + EDGE) / EDGE).clamp(0., 3.) * SPEED
        } else {
            0.
        };
        if velocity != 0. {
            let max = (ROW_HEIGHT * rows - height).max(0.);
            let next = (self.scroll_y + velocity * dt).clamp(0., max);
            if next != self.scroll_y {
                self.scroll_y = next;
                tx.scroll_to_instant(self.scroll_key(), 0., next);
                self.update_marquee();
            }
        }
        true
    }

    /// The press ended. A press that never became a box acts as a click on
    /// its row, or clears the selection below the rows.
    pub fn end_marquee(&mut self, tx: &mut Tx) {
        let Some(m) = self.marquee.take() else {
            return;
        };
        if !m.active {
            match m.row {
                Some(index) => self.click_row(index, m.mode, m.clicks, tx),
                None if m.start.1 >= ROW_HEIGHT * self.tree.rows.len() as f32 => {
                    self.tree.replace_selection(PathSet::new());
                }
                None => {}
            }
        }
        self.check_copy_selection();
    }

    /// Escape: restore the selection the box started from, else forget the cut.
    pub fn cancel_marquee(&mut self) -> bool {
        if let Some(m) = self.marquee.take() {
            self.tree.replace_selection(m.base);
            self.check_copy_selection();
            true
        } else {
            self.shared().clear_cut()
        }
    }

    /// The box in list coordinates: left, top, width, height.
    pub fn marquee_rect(&self) -> Option<[f32; 4]> {
        let m = self.marquee.as_ref().filter(|m| m.active)?;
        let end = m
            .frozen_end
            .unwrap_or_else(|| self.content_point(m.pointer));
        Some([
            m.start.0.min(end.0),
            m.start.1.min(end.1) - self.scroll_y,
            (end.0 - m.start.0).abs().max(1.),
            (end.1 - m.start.1).abs().max(1.),
        ])
    }

    /// `VELA_DEV_MARQUEE`: a frozen box over two named rows.
    pub fn preview_marquee(&mut self) {
        if self.marquee_preview {
            return;
        }
        let side = if self.left { Side::Local } else { Side::Remote };
        let Some((from, to)) = dev::marquee(side) else {
            return;
        };
        let index = |path: std::path::PathBuf| {
            let path = self.source.join(&self.tree.root, &path);
            self.tree
                .rows
                .iter()
                .position(|r| r.path().as_ref() == path)
        };
        let (Some(a), Some(b)) = (index(from), index(to)) else {
            return;
        };
        self.marquee_preview = true;
        self.tree
            .select_rows(Some((a, b)), &PathSet::new(), Selection::Single);
        self.marquee = Some(Marquee {
            frozen_end: Some((190., ROW_HEIGHT * (a.max(b) + 1) as f32 - 1.)),
            start: (100., ROW_HEIGHT * a.min(b) as f32),
            pointer: (190., ROW_HEIGHT * (b + 1) as f32 - 1.),
            base: PathSet::new(),
            mode: Selection::Single,
            active: true,
            last_edges: Some((a, b)),
            frame: Instant::now(),
            row: None,
            clicks: 0,
        });
    }
}
