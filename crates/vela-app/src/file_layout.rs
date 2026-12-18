//! Shared Files preferences and pointer capture. Save once on release, preview while dragging.
use crate::theme::Theme;
use gpui::{
    App, Bounds, CursorStyle, DispatchPhase, Div, ElementId, Global, IntoElement, MouseButton,
    MouseMoveEvent, MouseUpEvent, Pixels, Stateful, canvas, div, prelude::*, px,
};
use std::{cell::Cell, rc::Rc};
use vela_core::settings::{ColumnWidths, FilePaneSettings, FilesSettings, SortColumn};

#[derive(Default)]
pub struct FileLayout {
    pub settings: FilesSettings,
    pub commit: u64,
    pub(crate) columns: [([bool; 4], f32); 2],
    pub(crate) drag: Option<Drag>,
}
impl Global for FileLayout {}
#[derive(Clone, Copy, PartialEq)]
pub enum Target {
    Split,
    Column(bool, SortColumn),
}
pub(crate) struct Drag {
    target: Target,
    start: Pixels,
    initial: f32,
    bounds: Bounds<Pixels>,
    columns: [bool; 4],
    maximum: f32,
}
impl FileLayout {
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
            Target::Column(left, column) => width(self.pane(left).widths, column),
        }
    }
    fn set(&mut self, target: Target, value: f32) {
        match target {
            Target::Split => self.settings.split_ratio = value,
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
    fn move_to(&mut self, x: Pixels) {
        if let Some(drag) = &self.drag {
            let value = match drag.target {
                Target::Split => {
                    f32::from(x - drag.bounds.left()) / f32::from(drag.bounds.size.width).max(1.)
                }
                // Metadata handles sit on the left edge of right-anchored columns.
                Target::Column(..) => (drag.initial + f32::from(drag.start - x)).min(drag.maximum),
            };
            self.set(drag.target, value);
        }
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
pub fn handle(
    id: impl Into<ElementId>,
    target: Target,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    theme: Theme,
    cx: &App,
) -> Stateful<Div> {
    let active = cx
        .global::<FileLayout>()
        .drag
        .as_ref()
        .is_some_and(|d| d.target == target);
    div()
        .id(id)
        .debug_selector(|| "file-resize".to_owned())
        .absolute()
        .top_0()
        .bottom_0()
        .map(|d| match target {
            Target::Split => d.right(px(-4.)),
            Target::Column(..) => d.left(px(-8.)),
        })
        .w(px(8.))
        .cursor(CursorStyle::ResizeColumn)
        .occlude()
        .when(active, |d| d.bg(theme.hover))
        .hover(|d| d.bg(theme.hover))
        .child(
            div()
                .absolute()
                .left(px(3.))
                .top_0()
                .bottom_0()
                .w(px(1.))
                .bg(if active {
                    theme.secondary_text
                } else {
                    theme.border
                }),
        )
        .on_mouse_down(MouseButton::Left, move |event, _, cx| {
            cx.stop_propagation();
            let layout = cx.global_mut::<FileLayout>();
            if event.click_count == 2 {
                layout.drag = None;
                layout.set(
                    target,
                    match target {
                        Target::Split => 0.5,
                        Target::Column(_, column) => width(ColumnWidths::default(), column),
                    },
                );
                layout.commit = layout.commit.wrapping_add(1);
            } else {
                layout.drag = Some(Drag {
                    target,
                    start: event.position.x,
                    initial: layout.value(target),
                    bounds: bounds.get(),
                    columns: match target {
                        Target::Column(left, _) => layout.columns[left as usize].0,
                        _ => [false; 4],
                    },
                    maximum: match target {
                        Target::Column(left, _) => {
                            layout.value(target) + layout.columns[left as usize].1
                        }
                        _ => f32::MAX,
                    },
                });
            }
            cx.refresh_windows();
        })
        .on_click(|_, _, cx| cx.stop_propagation())
}
pub fn pointer() -> impl IntoElement {
    canvas(
        |_, _, _| (),
        |_, _, window, cx| {
            if cx.global::<FileLayout>().drag.is_some() {
                window.set_window_cursor_style(CursorStyle::ResizeColumn);
            }
            window.on_mouse_event(|event: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture
                    && event.pressed_button == Some(MouseButton::Left)
                    && cx.global::<FileLayout>().drag.is_some()
                {
                    cx.global_mut::<FileLayout>().move_to(event.position.x);
                    cx.refresh_windows();
                }
            });
            window.on_mouse_event(|event: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture
                    && event.button == MouseButton::Left
                    && cx.global::<FileLayout>().drag.is_some()
                {
                    let layout = cx.global_mut::<FileLayout>();
                    layout.move_to(event.position.x);
                    let changed = layout
                        .drag
                        .as_ref()
                        .is_some_and(|d| layout.value(d.target) != d.initial);
                    layout.drag = None;
                    if changed {
                        layout.commit = layout.commit.wrapping_add(1);
                    }
                    cx.refresh_windows();
                }
            });
        },
    )
    .absolute()
    .size(px(0.))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, Modifiers, MouseDownEvent, Render, TestAppContext, Window, point};

    struct Harness {
        target: Target,
        bounds: Rc<Cell<Bounds<Pixels>>>,
        clicks: usize,
    }
    impl Render for Harness {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let bounds = self.bounds.clone();
            div()
                .size_full()
                .pl(px(48.))
                .child(
                    div()
                        .id("header")
                        .relative()
                        .w(px(240.))
                        .h(px(30.))
                        .on_click(cx.listener(|this, _, _, _| this.clicks += 1))
                        .child(
                            canvas(move |rect, _, _| bounds.set(rect), |_, _, _, _| {})
                                .absolute()
                                .size_full(),
                        )
                        .child(handle(
                            "handle",
                            self.target,
                            self.bounds.clone(),
                            Theme::current(window, cx),
                            cx,
                        )),
                )
                .child(pointer())
        }
    }

    #[test]
    fn column_drag_freezes_visibility_and_limits_growth() {
        let mut layout = FileLayout {
            drag: Some(Drag {
                target: Target::Column(true, SortColumn::Size),
                start: px(100.),
                initial: 65.,
                bounds: Bounds::default(),
                columns: [true, true, false, false],
                maximum: 85.,
            }),
            ..Default::default()
        };
        layout.move_to(px(-100.));
        assert_eq!(layout.settings.left.widths.size, 85.);
        assert_eq!(
            layout.visible_columns(true),
            Some([true, true, false, false])
        );
        assert_eq!(layout.visible_columns(false), None);
        layout.move_to(px(200.));
        assert_eq!(layout.settings.left.widths.size, 48.);
        assert_eq!(
            layout.visible_columns(true),
            Some([true, true, false, false])
        );
        layout.drag = None;
        assert_eq!(layout.visible_columns(true), None);
    }

    #[gpui::test]
    fn resizing_and_resetting_never_clicks_the_header(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let mut layout = FileLayout::default();
            layout.columns[1] = ([true; 4], 40.);
            cx.set_global(layout);
        });
        let (view, cx) = cx.add_window_view(|_, _| Harness {
            target: Target::Column(true, SortColumn::Size),
            bounds: Rc::default(),
            clicks: 0,
        });
        cx.run_until_parked();
        let start = cx.debug_bounds("file-resize").unwrap().center();
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        let end = start + point(px(-40.), px(40.));
        cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::none());
        cx.update(|_, cx| {
            assert_eq!(cx.global::<FileLayout>().settings.left.widths.size, 105.);
            assert_eq!(cx.global::<FileLayout>().commit, 0);
        });
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        view.read_with(cx, |this, cx| {
            assert_eq!(this.clicks, 0);
            assert_eq!(cx.global::<FileLayout>().commit, 1);
            assert_eq!(
                cx.global::<FileLayout>().settings.right.widths,
                ColumnWidths::default()
            );
        });
        cx.simulate_event(MouseDownEvent {
            position: start,
            button: MouseButton::Left,
            click_count: 2,
            ..Default::default()
        });
        cx.simulate_mouse_up(start, MouseButton::Left, Modifiers::none());
        view.read_with(cx, |this, cx| {
            assert_eq!(this.clicks, 0);
            assert_eq!(cx.global::<FileLayout>().settings.left.widths.size, 65.);
        });
        cx.simulate_click(point(px(78.), px(15.)), Modifiers::none());
        assert_eq!(view.read_with(cx, |this, _| this.clicks), 1);
    }

    #[gpui::test]
    fn split_drag_clamps_and_double_click_resets(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let mut layout = FileLayout::default();
            layout.columns[1] = ([true; 4], 40.);
            cx.set_global(layout);
        });
        let (_, cx) = cx.add_window_view(|_, _| Harness {
            target: Target::Split,
            bounds: Rc::default(),
            clicks: 0,
        });
        cx.run_until_parked();
        let start = cx.debug_bounds("file-resize").unwrap().center();
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(
            point(px(-100.), px(10.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.update(|_, cx| assert_eq!(cx.global::<FileLayout>().settings.split_ratio, 0.15));
        cx.simulate_event(MouseDownEvent {
            position: start,
            button: MouseButton::Left,
            click_count: 2,
            ..Default::default()
        });
        cx.update(|_, cx| assert_eq!(cx.global::<FileLayout>().settings.split_ratio, 0.5));
    }
}
