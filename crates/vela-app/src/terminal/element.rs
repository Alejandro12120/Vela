// Adapted from Zed crates/terminal_view/src/terminal_element.rs (v1.27.0), GPL-3.0-or-later.

use std::{collections::HashMap, ops::Range};

use alacritty_terminal::{
    index::{Column, Direction, Line, Point as CellPoint},
    term::cell::Flags,
    vte::ansi::{Color, CursorShape, NamedColor},
};
use gpui::{
    App, Bounds, ContentMask, Element, ElementId, ElementInputHandler, Entity, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, Pixels, Point, ShapedLine, SharedString,
    StrikethroughStyle, Style, TextAlign, TextRun, UnderlineStyle, Window, fill, point, px,
    relative, rgb, size,
};

use super::{GridSize, view::TerminalView};

#[derive(Clone, Copy)]
pub(super) struct Geometry {
    pub origin: Point<Pixels>,
    pub height: Pixels,
    pub(super) width: Pixels,
    scale: f32,
    size: GridSize,
}

impl Geometry {
    fn new(bounds: Bounds<Pixels>, view: &TerminalView, window: &Window) -> Self {
        let scale = window.scale_factor();
        let snap = |value: Pixels| (value * scale).round() / scale;
        let (width, height) = view.geometry.filter(|old| old.scale == scale).map_or_else(
            || {
                let text = window.text_system();
                let font = text.resolve_font(&view.fonts[0]);
                let font_size = px(view.settings.size);
                let advance = text
                    .advance(font, font_size, 'M')
                    .map_or(font_size * 0.6, |size| size.width);
                // Kitty rounds the monospaced advance up in device pixels.
                let width = (advance * scale).ceil() / scale;
                let line_height = native_line_height(&view.settings.family, font_size * scale)
                    .map_or_else(
                        || text.ascent(font, font_size) + text.descent(font, font_size),
                        |height| height / scale,
                    );
                let height = (line_height.max(font_size) * scale).ceil() / scale;
                (width.max(px(1.)), height.max(px(1.)))
            },
            |old| (old.width, old.height),
        );
        let padding = px(6.);
        Self {
            origin: point(
                snap(bounds.origin.x + padding),
                snap(bounds.origin.y + padding),
            ),
            width,
            height,
            scale,
            size: GridSize {
                cols: ((bounds.size.width - padding * 2.) / width)
                    .floor()
                    .clamp(2., 1000.) as u16,
                rows: ((bounds.size.height - padding * 2.) / height)
                    .floor()
                    .clamp(1., 1000.) as u16,
                cell_width: f32::from(width * scale).round() as u16,
                cell_height: f32::from(height * scale).round() as u16,
            },
        }
    }

    pub fn cell(&self, position: Point<Pixels>, offset: usize) -> (CellPoint, Direction) {
        let x = ((position.x - self.origin.x) / self.width).clamp(0., f32::from(self.size.cols));
        let column = (x as usize).min(usize::from(self.size.cols - 1));
        let row = ((position.y - self.origin.y) / self.height)
            .clamp(0., f32::from(self.size.rows - 1)) as i32;
        let side = if x - column as f32 >= 0.5 {
            Direction::Right
        } else {
            Direction::Left
        };
        (
            CellPoint::new(Line(row - offset as i32), Column(column)),
            side,
        )
    }

    fn rect(self, col: usize, row: i32, columns: usize) -> Bounds<Pixels> {
        Bounds::new(
            self.origin + point(self.width * col as f32, self.height * row as f32),
            size(self.width * columns as f32, self.height),
        )
    }
}

pub(super) struct Surface(pub Entity<TerminalView>);

impl IntoElement for Surface {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

#[cfg(test)]
pub(crate) fn benchmark_prepaint(cx: &mut gpui::TestAppContext) {
    use std::{hint::black_box, time::Instant};

    let (terminal, cx) = cx.add_window_view(|_, cx| {
        let mut view = TerminalView::new(cx);
        let grid_size = GridSize {
            cols: 160,
            rows: 50,
            cell_width: 8,
            cell_height: 16,
        };
        let terminal = super::Terminal::new(&view.settings, grid_size);
        let line = "Compiling vela v0.1.3  │  File ── edit.txt";
        {
            let mut grid = terminal.grid.lock();
            for row in 0..50 {
                if row % 4 != 0 {
                    for (column, character) in line.chars().enumerate() {
                        grid.grid_mut()[CellPoint::new(Line(row), Column(column))].c = character;
                    }
                }
            }
        }
        view.terminal = Some(terminal);
        view
    });
    cx.update(|window, cx| {
        let geometry = Geometry {
            origin: point(px(6.), px(6.)),
            width: px(8.),
            height: px(16.),
            scale: window.scale_factor(),
            size: GridSize {
                cols: 160,
                rows: 50,
                cell_width: 8,
                cell_height: 16,
            },
        };
        terminal.update(cx, |view, _| view.geometry = Some(geometry));
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(1292.), px(812.)));
        let mut surface = Surface(terminal.clone());
        for _ in 0..5 {
            let start = Instant::now();
            for _ in 0..500 {
                black_box(surface.prepaint(None, None, bounds, &mut (), window, cx));
            }
            eprintln!(
                "perf terminal_prepaint_160x50_x500 {:.6} ms",
                start.elapsed().as_secs_f64() * 1000.
            );
        }
    });
}

#[cfg(test)]
thread_local! {
    static FULL_ROWS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[gpui::test]
fn trimmed_rows_match_full_cell_rendering(cx: &mut gpui::TestAppContext) {
    use alacritty_terminal::{
        index::Side,
        selection::{Selection, SelectionType},
    };
    let (terminal, cx) = cx.add_window_view(|_, cx| {
        let mut view = TerminalView::new(cx);
        let terminal = super::Terminal::new(
            &view.settings,
            GridSize {
                cols: 40,
                rows: 8,
                cell_width: 8,
                cell_height: 16,
            },
        );
        {
            let mut grid = terminal.grid.lock();
            for row in 0..7 {
                let cell = &mut grid.grid_mut()[CellPoint::new(Line(row), Column(2))];
                cell.c = 'x';
                cell.flags = [
                    Flags::empty(),
                    Flags::UNDERLINE,
                    Flags::INVERSE,
                    Flags::DIM,
                    Flags::BOLD,
                    Flags::ITALIC,
                    Flags::STRIKEOUT,
                ][row as usize];
            }
            grid.grid_mut()[CellPoint::new(Line(1), Column(2))]
                .set_underline_color(Some(Color::Named(NamedColor::Red)));
            grid.grid_mut()[CellPoint::new(Line(2), Column(2))].push_zerowidth('\u{301}');
            grid.grid_mut()[CellPoint::new(Line(3), Column(2))].c = '界';
            grid.grid_mut()[CellPoint::new(Line(3), Column(2))].flags = Flags::WIDE_CHAR;
            grid.grid_mut()[CellPoint::new(Line(3), Column(3))].flags = Flags::WIDE_CHAR_SPACER;
            let mut selection = Selection::new(
                SelectionType::Simple,
                CellPoint::new(Line(4), Column(0)),
                Side::Left,
            );
            selection.update(CellPoint::new(Line(5), Column(39)), Side::Right);
            grid.selection = Some(selection);
        }
        view.terminal = Some(terminal);
        view
    });
    cx.update(|window, cx| {
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(332.), px(140.)));
        let mut surface = Surface(terminal);
        FULL_ROWS.set(true);
        let full = surface.prepaint(None, None, bounds, &mut (), window, cx);
        FULL_ROWS.set(false);
        let trimmed = surface.prepaint(None, None, bounds, &mut (), window, cx);
        assert_eq!(full.backgrounds, trimmed.backgrounds);
        assert_eq!(full.cursor, trimmed.cursor);
        let runs = |frame: &Frame| {
            frame
                .runs
                .iter()
                .map(|run| {
                    (
                        run.key,
                        frame.text_buf[run.text.clone()].to_owned(),
                        run.col,
                        run.row,
                        run.columns,
                        run.fixed,
                    )
                })
                .collect::<Vec<_>>()
        };
        assert!(runs(&full) == runs(&trimmed));
    });
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct StyleKey {
    fg: u32,
    variant: usize,
    decoration: Flags,
    underline: Option<u32>,
}

#[derive(Default)]
pub(super) struct ShapeCache {
    styles: HashMap<(StyleKey, bool), HashMap<SharedString, CachedLine>>,
    frame_seq: u64,
    count: usize,
}

struct CachedLine {
    line: ShapedLine,
    last_used: u64,
}

impl ShapeCache {
    pub(super) fn clear(&mut self) {
        self.styles.clear();
        self.count = 0;
    }

    fn begin_frame(&mut self) {
        self.frame_seq += 1;
        if self.count > 2048 || self.frame_seq.is_multiple_of(120) {
            let cutoff = self.frame_seq.saturating_sub(4);
            self.styles.retain(|_, lines| {
                let before = lines.len();
                lines.retain(|_, line| line.last_used >= cutoff);
                self.count -= before - lines.len();
                !lines.is_empty()
            });
        }
    }
}

struct Run {
    key: StyleKey,
    text: Range<usize>,
    trailing_spaces: usize,
    col: usize,
    row: i32,
    columns: usize,
    fixed: bool,
}

#[derive(Default)]
pub(super) struct Frame {
    default_background: u32,
    backgrounds: Vec<(u32, Bounds<Pixels>)>,
    runs: Vec<Run>,
    text_buf: String,
    cursor: Option<(CursorShape, u32, Bounds<Pixels>)>,
}

impl Element for Surface {
    type RequestLayoutState = ();
    type PrepaintState = Frame;

    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let style = Style {
            size: size(relative(1.).into(), relative(1.).into()),
            ..Style::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Frame {
        let glassy = crate::theme::Theme::current(window, cx).glassy;
        self.0.update(cx, |view, cx| {
            let geometry = Geometry::new(bounds, view, window);
            if view
                .geometry
                .is_some_and(|old| old.width != geometry.width || old.scale != geometry.scale)
            {
                view.shaped.borrow_mut().clear();
            }
            view.geometry = Some(geometry);
            view.spawn_measured(geometry.size, window, cx);
            view.ime_bounds = None;
            let mut frame = std::mem::take(&mut view.frame);
            let palette = &view.palette;
            let Some(terminal) = view.terminal.as_mut() else {
                frame.default_background = palette.background;
                return frame;
            };
            terminal.resize(geometry.size);
            let grid = terminal.grid.lock();
            terminal.refresh_mouse(&grid);
            let content = grid.renderable_content();
            let background = palette.color(
                alacritty_terminal::vte::ansi::Color::Named(NamedColor::Background),
                content.colors,
            );
            frame.default_background = background;
            let cursor = content.cursor.point;
            let focus = view.focus.is_focused(window) && window.is_window_active();
            let shape = if content.cursor.shape == CursorShape::Hidden || terminal.ended() {
                CursorShape::Hidden
            } else if focus {
                content.cursor.shape
            } else {
                CursorShape::HollowBlock
            };
            let mut background_run: Option<(Option<u32>, usize, i32, usize)> = None;
            let mut text_run: Option<Run> = None;

            let default_fg = palette.color(Color::Named(NamedColor::Foreground), content.colors);
            let has_selection = content.selection.is_some();
            for row in 0..geometry.size.rows as i32 {
                let line = Line(row - content.display_offset as i32);
                let cells = &grid.grid()[line];
                let row_has_selection = has_selection
                    && content.selection.is_some_and(|selection| {
                        selection.start.line <= line && line <= selection.end.line
                    });
                let row_has_cursor = cursor.line == line;
                let mut end = geometry.size.cols as usize;
                #[cfg(test)]
                let full_rows = FULL_ROWS.get();
                #[cfg(not(test))]
                let full_rows = false;
                if !full_rows && !row_has_selection && !row_has_cursor {
                    while end > 0 {
                        let cell = &cells[Column(end - 1)];
                        if cell.c != ' '
                            || !cell.flags.is_empty()
                            || cell.extra.is_some()
                            || !matches!(cell.bg, Color::Named(NamedColor::Background))
                        {
                            break;
                        }
                        end -= 1;
                    }
                }
                for col in 0..end {
                    let cell = &cells[Column(col)];
                    let point = CellPoint::new(line, Column(col));
                    let flags = cell.flags;
                    if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                        continue;
                    }
                    let columns = if flags.contains(Flags::WIDE_CHAR) {
                        2
                    } else {
                        1
                    };
                    let plain = cell.flags.is_empty() && cell.extra.is_none();
                    let mut fg = if matches!(cell.fg, Color::Named(NamedColor::Foreground)) {
                        default_fg
                    } else {
                        palette.color(cell.fg, content.colors)
                    };
                    let mut bg = if matches!(cell.bg, Color::Named(NamedColor::Background)) {
                        background
                    } else {
                        palette.color(cell.bg, content.colors)
                    };
                    let mut explicit = !matches!(
                        cell.bg,
                        alacritty_terminal::vte::ansi::Color::Named(NamedColor::Background)
                    );
                    if flags.contains(Flags::INVERSE) {
                        std::mem::swap(&mut fg, &mut bg);
                        explicit = true;
                    }
                    if flags.contains(Flags::DIM) {
                        fg = dim(fg, bg);
                    }
                    if row_has_selection
                        && content.selection.is_some_and(|selection| {
                            selection.contains(point)
                                || (columns == 2
                                    && selection
                                        .contains(CellPoint::new(point.line, Column(col + 1))))
                        })
                    {
                        explicit = true;
                        (fg, bg) = (
                            palette.selection_foreground.unwrap_or(
                                if palette.selection_background.is_none() {
                                    bg
                                } else {
                                    fg
                                },
                            ),
                            palette.selection_background.unwrap_or(fg),
                        );
                    }
                    if row_has_cursor && point == cursor {
                        let rect = geometry.rect(col, row, columns);
                        view.ime_bounds = Some(rect);
                        let cursor_color = content.colors[NamedColor::Cursor]
                            .map(|rgb| u32::from_be_bytes([0, rgb.r, rgb.g, rgb.b]))
                            .or(palette.cursor)
                            .unwrap_or(fg);
                        if shape == CursorShape::Block {
                            fg = palette
                                .cursor_text
                                .filter(|_| palette.cursor.is_some())
                                .unwrap_or(bg);
                            explicit = true;
                            bg = cursor_color;
                        } else {
                            frame.cursor = Some((shape, cursor_color, rect));
                        }
                    }
                    let bg = (bg != background || (glassy && explicit)).then_some(bg);
                    match &mut background_run {
                        Some((color, start, line, count))
                            if *color == bg && *line == row && *start + *count == col =>
                        {
                            *count += columns
                        }
                        _ => {
                            if let Some((Some(color), start, line, count)) =
                                background_run.replace((bg, col, row, columns))
                            {
                                frame
                                    .backgrounds
                                    .push((color, geometry.rect(start, line, count)));
                            }
                        }
                    }
                    let decoration = flags & (Flags::ALL_UNDERLINES | Flags::STRIKEOUT);
                    if flags.contains(Flags::HIDDEN) {
                        continue;
                    }
                    let key = StyleKey {
                        fg,
                        variant: usize::from(flags.contains(Flags::BOLD))
                            | (usize::from(flags.contains(Flags::ITALIC)) << 1),
                        decoration,
                        underline: if plain {
                            None
                        } else {
                            cell.underline_color()
                                .map(|color| palette.color(color, content.colors))
                        },
                    };
                    let combining = if plain {
                        &[][..]
                    } else {
                        cell.zerowidth().unwrap_or_default()
                    };
                    let fixed = columns == 1 && combining.is_empty();
                    let character = if cell.c.is_control() { ' ' } else { cell.c };
                    let blank = character == ' ' && combining.is_empty() && decoration.is_empty();
                    if let Some(run) = &mut text_run
                        && fixed
                        && run.fixed
                        && run.key == key
                        && run.row == row
                        && run.col + run.columns + run.trailing_spaces == col
                    {
                        if blank {
                            run.trailing_spaces += 1;
                        } else {
                            frame
                                .text_buf
                                .extend(std::iter::repeat_n(' ', run.trailing_spaces));
                            frame.text_buf.push(character);
                            run.text.end = frame.text_buf.len();
                            run.columns += run.trailing_spaces + 1;
                            run.trailing_spaces = 0;
                        }
                    } else {
                        frame.runs.extend(text_run.take());
                        if !blank {
                            let start = frame.text_buf.len();
                            frame.text_buf.push(character);
                            frame.text_buf.extend(combining);
                            text_run = Some(Run {
                                key,
                                text: start..frame.text_buf.len(),
                                trailing_spaces: 0,
                                col,
                                row,
                                columns,
                                fixed,
                            });
                        }
                    }
                }
            }
            frame.runs.extend(text_run);
            if let Some((Some(color), col, row, columns)) = background_run {
                frame
                    .backgrounds
                    .push((color, geometry.rect(col, row, columns)));
            }
            if crate::dev::logging() && view.last_logged_size != Some(geometry.size) {
                view.last_logged_size = Some(geometry.size);
                crate::dev::log(format!(
                    "Terminal grid: {}×{}",
                    geometry.size.cols, geometry.size.rows
                ));
            }
            frame
        })
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        frame: &mut Frame,
        window: &mut Window,
        cx: &mut App,
    ) {
        let view = self.0.read(cx);
        let cache = view.shaped.clone();
        let mut cache = cache.borrow_mut();
        cache.begin_frame();
        let frame_seq = cache.frame_seq;
        let mut new_lines = 0;
        let geometry = view.geometry.unwrap();
        let fonts = view.fonts.clone();
        let font_size = px(view.settings.size);
        let focus = view.focus.clone();
        let ime = view
            .ime_bounds
            .zip(view.marked.as_ref())
            .map(|(rect, marked)| (rect, marked.text.replace(['\n', '\r'], " "), view.palette));
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.0.clone()), cx);
        let theme = crate::theme::Theme::current(window, cx);
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            window.paint_quad(fill(bounds, theme.content(rgb(frame.default_background))));
            for &(color, rect) in &frame.backgrounds {
                window.paint_quad(fill(rect, rgb(color)));
            }
            for run in &frame.runs {
                let rect = geometry.rect(run.col, run.row, run.columns);
                let flags = run.key.decoration;
                let foreground = rgb(run.key.fg).into();
                let underline = rgb(run.key.underline.unwrap_or(run.key.fg)).into();
                let text = &frame.text_buf[run.text.clone()];
                let lines = cache.styles.entry((run.key, run.fixed)).or_default();
                let shaped = if let Some(entry) = lines.get_mut(text) {
                    entry.last_used = frame_seq;
                    &entry.line
                } else {
                    let text: SharedString = text.to_owned().into();
                    let line = window.text_system().shape_line(
                        text,
                        font_size,
                        &[TextRun {
                            len: run.text.len(),
                            font: fonts[run.key.variant].clone(),
                            color: foreground,
                            strikethrough: flags.contains(Flags::STRIKEOUT).then_some(
                                StrikethroughStyle {
                                    color: Some(foreground),
                                    thickness: px(1.),
                                },
                            ),
                            ..Default::default()
                        }],
                        run.fixed.then_some(geometry.width),
                    );
                    new_lines += 1;
                    &lines
                        .entry(line.text.clone())
                        .or_insert(CachedLine {
                            line,
                            last_used: frame_seq,
                        })
                        .line
                };
                let _ = shaped.paint(
                    rect.origin,
                    geometry.height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
                if flags.intersects(Flags::ALL_UNDERLINES) {
                    let base = point(rect.left(), rect.bottom() - px(2.));
                    if flags.intersects(Flags::DOTTED_UNDERLINE | Flags::DASHED_UNDERLINE) {
                        let segment = if flags.contains(Flags::DOTTED_UNDERLINE) {
                            1
                        } else {
                            3
                        };
                        let step = segment + 2;
                        for x in (0..f32::from(rect.size.width) as usize).step_by(step) {
                            let x = px(x as f32);
                            let width = px(segment as f32).min(rect.size.width - x);
                            window.paint_quad(fill(
                                Bounds::new(base + point(x, px(0.)), size(width, px(1.))),
                                underline,
                            ));
                        }
                    } else {
                        let style = UnderlineStyle {
                            color: Some(underline),
                            thickness: px(1.),
                            wavy: flags.contains(Flags::UNDERCURL),
                        };
                        window.paint_underline(base, rect.size.width, &style);
                        if flags.contains(Flags::DOUBLE_UNDERLINE) {
                            window.paint_underline(
                                base - point(px(0.), px(2.)),
                                rect.size.width,
                                &style,
                            );
                        }
                    }
                }
            }
            if let Some((shape, color, rect)) = frame.cursor {
                paint_cursor(shape, color, rect, window);
            }
            if let Some((rect, text, palette)) = ime {
                let shaped = window.text_system().shape_line(
                    text.clone().into(),
                    font_size,
                    &[TextRun {
                        len: text.len(),
                        font: fonts[0].clone(),
                        color: rgb(palette.foreground).into(),
                        underline: Some(UnderlineStyle {
                            thickness: px(1.),
                            ..Default::default()
                        }),
                        ..Default::default()
                    }],
                    None,
                );
                window.paint_quad(fill(
                    Bounds::new(rect.origin, size(shaped.width, geometry.height)),
                    rgb(palette.background),
                ));
                let _ = shaped.paint(
                    rect.origin,
                    geometry.height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }
        });
        cache.count += new_lines;
        frame.backgrounds.clear();
        frame.runs.clear();
        frame.text_buf.clear();
        frame.cursor = None;
        self.0
            .update(cx, |view, _| view.frame = std::mem::take(frame));
    }
}

fn paint_cursor(shape: CursorShape, color: u32, rect: Bounds<Pixels>, window: &mut Window) {
    let mut bar = |x, y, width, height| {
        window.paint_quad(fill(
            Bounds::new(point(x, y), size(width, height)),
            rgb(color),
        ));
    };
    match shape {
        CursorShape::Beam => bar(rect.left(), rect.top(), px(1.5), rect.size.height),
        CursorShape::Underline => bar(rect.left(), rect.bottom() - px(2.), rect.size.width, px(2.)),
        CursorShape::HollowBlock => {
            bar(rect.left(), rect.top(), rect.size.width, px(1.));
            bar(rect.left(), rect.bottom() - px(1.), rect.size.width, px(1.));
            bar(rect.left(), rect.top(), px(1.), rect.size.height);
            bar(rect.right() - px(1.), rect.top(), px(1.), rect.size.height);
        }
        _ => {}
    }
}

fn dim(foreground: u32, background: u32) -> u32 {
    let channel = |shift: u32| {
        let fg = (foreground >> shift) & 255_u32;
        let bg = (background >> shift) & 255_u32;
        (fg * 2 + bg * 3) / 5
    };
    (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

/// Use AppKit's typographic metrics for the same face at the physical size.
/// GPUI's font-kit backend can report a shorter ascent and descent for patched
/// fonts, making the grid denser than Kitty's CoreText renderer.
#[cfg(target_os = "macos")]
fn native_line_height(family: &str, device_size: Pixels) -> Option<Pixels> {
    use objc2::{class, msg_send, runtime::AnyObject};
    use objc2_foundation::NSString;

    let family = NSString::from_str(family);
    let size = f64::from(f32::from(device_size));

    // SAFETY: The font is borrowed from AppKit for the duration of these calls.
    // The selector signatures use CGFloat and NSUInteger on 64-bit macOS.
    unsafe {
        let mut font: *mut AnyObject =
            msg_send![class!(NSFont), fontWithName: &*family, size: size];
        if font.is_null() {
            let manager: *mut AnyObject = msg_send![class!(NSFontManager), sharedFontManager];
            font = msg_send![manager, fontWithFamily: &*family, traits: 0usize, weight: 5isize, size: size];
        }
        if font.is_null() {
            return None;
        }
        let ascent: f64 = msg_send![font, ascender];
        let descent: f64 = msg_send![font, descender];
        let leading: f64 = msg_send![font, leading];
        Some(px((ascent - descent + leading.max(0.0)) as f32))
    }
}

#[cfg(not(target_os = "macos"))]
fn native_line_height(_: &str, _: Pixels) -> Option<Pixels> {
    None
}
