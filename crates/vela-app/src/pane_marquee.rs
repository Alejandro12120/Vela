use super::*;
use gpui::{MouseMoveEvent, MouseUpEvent, Point, point};

pub(super) struct Marquee {
    frozen_end: Option<Point<Pixels>>,
    start: Point<Pixels>,   // content coordinates; remains fixed while scrolling
    pointer: Point<Pixels>, // window coordinates
    base: PathSet,
    mode: Selection,
    active: bool,
    last_edges: Option<(usize, usize)>,
    frame: Instant,
}

impl Pane {
    fn content_point(&self, position: Point<Pixels>) -> Point<Pixels> {
        let bounds = self.marquee_bounds.get();
        point(
            position.x - bounds.left(),
            position.y - bounds.top() - self.scroll.0.borrow().base_handle.offset().y,
        )
    }

    pub(super) fn begin_marquee(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.suppress_click = false;
        let name_press = std::mem::take(&mut self.name_press);
        if self.rename.is_some() || self.menu.is_some() {
            return;
        }
        self.list_focus.focus(window, cx);
        if name_press {
            // A press on an icon or name selects on click or starts a file drag.
            self.marquee = None;
            return;
        }
        self.marquee = Some(Marquee {
            frozen_end: None,
            start: self.content_point(event.position),
            pointer: event.position,
            base: self.tree.selected.clone(),
            mode: if event.modifiers.secondary(cx) {
                Selection::Toggle
            } else if event.modifiers.shift {
                Selection::Range
            } else {
                Selection::Single
            },
            active: false,
            last_edges: Some((usize::MAX, usize::MAX)),
            frame: Instant::now(),
        });
    }

    pub(super) fn move_marquee(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.pressed_button != Some(MouseButton::Left) {
            // A release the list never saw (a child's click handler stopped it, or it
            // happened outside the window) must not leave the gesture armed.
            if !self.marquee_preview && self.marquee.take().is_some() {
                self.check_copy_selection();
                cx.notify();
            }
            return;
        }
        let content = self.content_point(event.position);
        let Some(m) = self.marquee.as_mut() else {
            return;
        };
        m.pointer = event.position;
        if !m.active
            && ((content.x - m.start.x).pow(2.) + (content.y - m.start.y).pow(2.)) >= px(16.)
        {
            m.active = true;
            self.suppress_click = true;
            self.update_marquee(cx);
            cx.on_next_frame(window, |this, window, cx| this.marquee_frame(window, cx));
        } else if m.active {
            self.update_marquee(cx);
        }
    }

    fn update_marquee(&mut self, cx: &mut Context<Self>) {
        let Some(m) = self.marquee.as_ref() else {
            return;
        };
        let end = m
            .frozen_end
            .unwrap_or_else(|| self.content_point(m.pointer));
        let height = ROW_HEIGHT * self.tree.rows.len();
        let edges = if self.tree.rows.is_empty()
            || m.start.y.min(end.y) >= height
            || m.start.y.max(end.y) < px(0.)
        {
            None
        } else {
            Some((
                (m.start.y.max(px(0.)) / ROW_HEIGHT) as usize,
                (end.y.max(px(0.)) / ROW_HEIGHT) as usize,
            ))
        };
        let m = self.marquee.as_mut().unwrap();
        if edges != m.last_edges || !self.suppress_click {
            self.tree.select_rows(edges, &m.base, m.mode);
            m.last_edges = edges;
        }
        // The rectangle also follows horizontal movement with an unchanged row range.
        cx.notify();
    }

    fn marquee_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let bounds = self.marquee_bounds.get();
        let pointer = window.mouse_position();
        let Some(m) = self.marquee.as_mut().filter(|m| m.active) else {
            return;
        };
        let moved = m.pointer != pointer;
        m.pointer = pointer;
        let dt = m.frame.elapsed().as_secs_f32().min(0.05);
        m.frame = Instant::now();
        let y = f32::from(pointer.y - bounds.top());
        let h = f32::from(bounds.size.height);
        let velocity = if y < 24. {
            -((24. - y) / 24.).clamp(0., 3.) * 300.
        } else if y > h - 24. {
            ((y - h + 24.) / 24.).clamp(0., 3.) * 300.
        } else {
            0.
        };
        let scroll = self.scroll.0.borrow().base_handle.clone();
        let offset = scroll.offset();
        let max = (ROW_HEIGHT * self.tree.rows.len() - bounds.size.height).max(px(0.));
        scroll.set_offset(point(
            offset.x,
            (offset.y - px(velocity * dt)).clamp(-max, px(0.)),
        ));
        if moved || scroll.offset() != offset {
            self.update_marquee(cx);
        }
        cx.on_next_frame(window, |this, window, cx| this.marquee_frame(window, cx));
    }

    pub(super) fn end_marquee(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(m) = self.marquee.take() else {
            return;
        };
        if !m.active && m.start.y >= ROW_HEIGHT * self.tree.rows.len() {
            self.tree.replace_selection(PathSet::new());
        }
        self.check_copy_selection();
        cx.notify();
    }

    pub(super) fn cancel_marquee(&mut self, cx: &mut Context<Self>) {
        if let Some(m) = self.marquee.take() {
            self.tree.replace_selection(m.base);
            self.suppress_click = true;
            self.check_copy_selection();
            cx.notify();
        } else if !super::finder::clear_cut(cx) {
            cx.propagate();
        }
    }

    pub(super) fn marquee_overlay(&self, theme: Theme) -> Option<Div> {
        let m = self.marquee.as_ref().filter(|m| m.active)?;
        let end = m
            .frozen_end
            .unwrap_or_else(|| self.content_point(m.pointer));
        let offset = self.scroll.0.borrow().base_handle.offset().y;
        Some(
            div()
                .absolute()
                .left(m.start.x.min(end.x))
                .top(m.start.y.min(end.y) + offset)
                .w((end.x - m.start.x).abs().max(px(1.)))
                .h((end.y - m.start.y).abs().max(px(1.)))
                .rounded(px(2.))
                .border_1()
                .border_color(theme.accent)
                .bg(theme.accent.opacity(0.12)),
        )
    }

    pub(super) fn preview_marquee(&mut self) {
        if self.marquee_preview {
            return;
        }
        let Some((from, to)) = dev::marquee(self.source.side()) else {
            return;
        };
        let index = |path: PathBuf| {
            self.tree
                .rows
                .iter()
                .position(|r| r.path().as_ref() == self.source.join(&self.tree.root, &path))
        };
        let (Some(a), Some(b)) = (index(from), index(to)) else {
            return;
        };
        self.marquee_preview = true;
        self.tree
            .select_rows(Some((a, b)), &PathSet::new(), Selection::Single);
        let bounds = self.marquee_bounds.get();
        self.marquee = Some(Marquee {
            frozen_end: Some(point(px(190.), ROW_HEIGHT * (a.max(b) + 1) - px(1.))),
            start: point(px(100.), ROW_HEIGHT * a.min(b)),
            pointer: point(
                bounds.left() + px(190.),
                bounds.top() + ROW_HEIGHT * (b + 1) - px(1.),
            ),
            base: PathSet::new(),
            mode: Selection::Single,
            active: true,
            last_edges: Some((a, b)),
            frame: Instant::now(),
        });
    }
}
