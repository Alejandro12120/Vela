//! Rune surface for the alacritty_terminal grid: rewritten from vela-app's
//! GPUI `element.rs` and `view.rs` (painting, focus, selection, pointer).
//!
//! Rows become `rune::GridRow`s (one shaped line per row plus pinned cells for
//! non-ASCII glyphs), cached by a content hash so an unchanged row keeps its
//! shaped layout. Cursor shapes other than a block draw as small overlays.

use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    rc::Rc,
    sync::Arc,
    task::{Context, Wake},
    time::{Duration, Instant},
};

use alacritty_terminal::{
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::{TermMode, cell::Flags},
    vte::ansi::{Color as AnsiColor, CursorShape, NamedColor},
};
use rune::{
    Color, Drag, El, Family, GridRow, KeyEvent, Mods, Phase, PointerButton, Span, TextDecoration,
    TextStyle, Tx, WheelEvent, el, grid,
};
use vela_core::{appearance::TerminalColors, settings::TerminalColorSource};

use super::{
    GridSize, Redraw, Terminal,
    colors::{Palette, terminal_palette},
    imported::{ImportedConfig, OptionAsAlt},
    input::{self, Shortcut},
    mouse,
};

/// Vela's terminal inset (`element.rs` `Geometry::new`).
pub const PADDING: f32 = 6.0;
const MIN_FONT: f32 = 6.0;
const MAX_FONT: f32 = 48.0;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Cursor {
    shape: CursorShape,
    color: u32,
    col: u16,
    row: u16,
    width: u16,
}

pub struct TermPane {
    terminal: Option<Terminal>,
    pub error: Option<String>,
    /// The configuration as read; `settings` is the resolved, effective copy.
    config: ImportedConfig,
    settings: ImportedConfig,
    family: &'static str,
    font_override: Option<f32>,
    copy_on_select: Option<bool>,
    palette: Palette,
    color_source: TerminalColorSource,
    scale: f32,
    cell: (f32, f32),
    tracking: f32,
    size: Option<GridSize>,
    rows: Vec<Rc<GridRow>>,
    hashes: Vec<u64>,
    cursor: Option<Cursor>,
    background: u32,
    foreground: u32,
    selecting: bool,
    mouse_press: Option<gpui::MouseButton>,
    last_report: Option<Point>,
    scroll_remainder: f32,
    pending_input: Option<String>,
    shell: (String, Vec<std::ffi::OsString>),
    pub focused: bool,
    /// Bytes the key handler sent, for headless tests.
    #[cfg(test)]
    pub(crate) sent: Vec<Vec<u8>>,
}

fn leak_family(family: &str) -> &'static str {
    // Rune's `Family::Named` wants a static name; the configured family is
    // chosen once per (re)load, so leaking a few bytes per reload is fine.
    Box::leak(family.to_owned().into_boxed_str())
}

pub fn default_shell() -> (String, Vec<std::ffi::OsString>) {
    if let Ok(command) = std::env::var("VELA_RUNE_SHELL") {
        let mut parts = command.split_whitespace().map(str::to_owned);
        if let Some(program) = parts.next() {
            return (program, parts.map(Into::into).collect());
        }
    }
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    (shell, Vec::new())
}

impl TermPane {
    pub fn new(
        mut config: ImportedConfig,
        color_source: TerminalColorSource,
        theme: TerminalColors,
        font_override: Option<f32>,
        copy_on_select: Option<bool>,
    ) -> Self {
        let names: Vec<String> = rune::text::installed_families()
            .iter()
            .map(|family| family.name().to_owned())
            .collect();
        let configured = config.family.clone();
        let mut settings = config.clone();
        settings.resolve_family(&names);
        crate::dev::log(format!(
            "Terminal: config {}; font_family {configured}; resolved {}; installed {}",
            settings
                .path
                .as_ref()
                .map_or_else(|| "none".to_owned(), |path| path.display().to_string()),
            settings.family,
            if names
                .iter()
                .any(|name| crate::theme::family_key_eq(name, &configured))
            {
                "yes"
            } else {
                "no"
            }
        ));
        let family = leak_family(&settings.family);
        let palette = terminal_palette(color_source, config.has_palette(), config.palette, theme);
        config.size = config.size.clamp(1.0, 200.0);
        let mut pane = Self {
            terminal: None,
            error: None,
            settings,
            config,
            family,
            font_override: font_override.map(|size| size.clamp(MIN_FONT, MAX_FONT)),
            copy_on_select,
            palette,
            color_source,
            scale: 1.0,
            cell: (8.0, 16.0),
            tracking: 0.0,
            size: None,
            rows: Vec::new(),
            hashes: Vec::new(),
            cursor: None,
            background: palette.background,
            foreground: palette.foreground,
            selecting: false,
            mouse_press: None,
            last_report: None,
            scroll_remainder: 0.0,
            pending_input: crate::dev::terminal_input(),
            shell: default_shell(),
            focused: false,
            #[cfg(test)]
            sent: Vec::new(),
        };
        pane.settings.size = pane.font_size();
        pane
    }

    #[cfg(test)]
    pub(crate) fn with_shell(mut self, program: &str, args: &[&str]) -> Self {
        self.shell = (program.into(), args.iter().map(Into::into).collect());
        self
    }

    pub fn font_size(&self) -> f32 {
        self.font_override.unwrap_or(self.config.size)
    }

    pub fn grid_size(&self) -> Option<(u16, u16)> {
        self.size.map(|size| (size.cols, size.rows))
    }

    pub fn started(&self) -> bool {
        self.terminal.is_some()
    }

    pub fn set_theme(&mut self, theme: TerminalColors) {
        let palette = terminal_palette(
            self.color_source,
            self.config.has_palette(),
            self.config.palette,
            theme,
        );
        if palette != self.palette {
            self.palette = palette;
            if let Some(terminal) = &self.terminal {
                terminal.set_palette(palette);
            }
            self.hashes.clear();
            self.refresh();
        }
    }

    fn style(&self) -> TextStyle {
        let mut style = TextStyle::new(self.settings.size, 400.0).lh(self.cell.1);
        style.family = Family::Named(self.family);
        style.features = "'calt' 0, 'liga' 0";
        style.tracking(self.tracking)
    }

    /// Kitty's cell: the monospaced advance rounded up to device pixels, and
    /// the face's ascent plus descent, also rounded up (`element.rs`).
    fn measure(&mut self) {
        let size = self.settings.size;
        let mut style = TextStyle::new(size, 400.0);
        style.family = Family::Named(self.family);
        style.features = "'calt' 0, 'liga' 0";
        let advance = rune::text::advance("MMMMMMMMMM", style) / 10.0;
        let advance = if advance > 1.0 { advance } else { size * 0.6 };
        let scale = self.scale.max(0.5);
        let width = ((advance * scale).ceil() / scale).max(1.0);
        let natural = rune::text::measure_line_metrics_with(
            "M",
            style,
            None,
            rune::text::RichLayoutOptions::default()
                .line_height_mode(rune::text::LineHeightMode::FontMetrics),
        )
        .first()
        .map_or(size * 1.2, |line| line.line_height);
        let height = ((natural.max(size) * scale).ceil() / scale).max(1.0);
        self.cell = (width, height);
        self.tracking = width - advance;
    }

    /// The pane's laid-out size changed: refit the grid, start the shell on
    /// the first layout, and resize the PTY.
    pub fn layout(&mut self, width: f32, height: f32, scale: f32) {
        if scale != self.scale || self.size.is_none() {
            self.scale = scale;
            self.measure();
        }
        let (cw, ch) = self.cell;
        let size = GridSize {
            cols: ((width - PADDING * 2.0) / cw).floor().clamp(2.0, 1000.0) as u16,
            rows: ((height - PADDING * 2.0) / ch).floor().clamp(1.0, 1000.0) as u16,
            cell_width: (cw * scale).round() as u16,
            cell_height: (ch * scale).round() as u16,
        };
        if self.size == Some(size) {
            return;
        }
        self.size = Some(size);
        match &mut self.terminal {
            Some(terminal) => terminal.resize(size),
            None => self.start(size),
        }
        self.refresh();
    }

    fn start(&mut self, size: GridSize) {
        let (program, args) = self.shell.clone();
        match Terminal::spawn_with_env(&program, args, Vec::new(), &self.settings, size) {
            Ok(terminal) => {
                terminal.set_palette(self.palette);
                terminal.listener.redraw.visible(true);
                if let Some(text) = self.pending_input.take() {
                    terminal.send(text.into_bytes());
                }
                self.terminal = Some(terminal);
            }
            Err(error) => self.error = Some(format!("Couldn't start {program}: {error}")),
        }
    }

    /// Headless scenes: runs a fixed sample in a grid that fits `width` x
    /// `height`, waits for its output and selects part of a line, so one
    /// frame shows colours, attributes, wide cells, selection and the cursor.
    pub fn demo(&mut self, width: f32, height: f32) {
        const SAMPLE: &str = r#"printf '\033[1mbold\033[0m \033[3mitalic\033[0m \033[4munderline\033[0m \033[9mstrike\033[0m \033[2mdim\033[0m \033[7minverse\033[0m\n'
for c in 31 32 33 34 35 36 37 90 91 92 93 94 95 96; do printf '\033[%sm%s\033[0m ' $c $c; done; printf '\n'
for c in 41 42 43 44 45 46 47; do printf '\033[%sm  \033[0m' $c; done; printf ' \033[38;2;255;128;0mtruecolor\033[0m\n'
printf 'wide: 日本語 ñandú → ✓\n'
printf 'vela@rune:~$ ls -la /var/tmp\n'
printf 'select this text with the pointer\n'
printf '$ '
sleep 30"#;
        self.shell = ("/bin/sh".into(), vec!["-c".into(), SAMPLE.into()]);
        self.pending_input = None;
        self.layout(width, height, self.scale);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !self.screen_text().contains("$ ") {
            std::thread::sleep(Duration::from_millis(20));
            self.refresh();
        }
        if let Some(terminal) = &self.terminal {
            let mut grid = terminal.grid.lock();
            let start = Point::new(Line(5), Column(0));
            let mut selection = Selection::new(SelectionType::Simple, start, Side::Left);
            selection.update(Point::new(Line(5), Column(15)), Side::Right);
            grid.selection = Some(selection);
        }
        self.focused = true;
        self.refresh();
    }

    /// Starts the waker bridge once the shell runs; true when it started.
    pub fn start_bridge(&self, waker: rune::Waker) -> bool {
        let Some(terminal) = &self.terminal else {
            return false;
        };
        bridge(terminal.listener.redraw.clone(), waker);
        true
    }

    /// Drains the PTY's dirty flag; true when rows were rebuilt.
    pub fn poll(&mut self) -> bool {
        let dirty = self
            .terminal
            .as_ref()
            .is_some_and(|terminal| terminal.listener.redraw.drain());
        if dirty {
            self.refresh();
        }
        dirty
    }

    pub fn ended(&self) -> bool {
        self.terminal.as_ref().is_some_and(Terminal::ended)
    }

    /// Rebuilds the visible rows from the grid, reusing unchanged rows.
    pub fn refresh(&mut self) {
        let (Some(terminal), Some(size)) = (&self.terminal, self.size) else {
            return;
        };
        let palette = self.palette;
        let style = self.style();
        let grid = terminal.grid.lock();
        terminal.refresh_mouse(&grid);
        let content = grid.renderable_content();
        let colors = content.colors;
        let background = palette.color(AnsiColor::Named(NamedColor::Background), colors);
        let foreground = palette.color(AnsiColor::Named(NamedColor::Foreground), colors);
        let shape = if content.cursor.shape == CursorShape::Hidden || terminal.ended() {
            CursorShape::Hidden
        } else if self.focused {
            content.cursor.shape
        } else {
            CursorShape::HollowBlock
        };
        let cursor_point = content.cursor.point;
        let selection = content.selection;
        let offset = content.display_offset as i32;
        let cols = usize::from(size.cols).min(grid.columns());
        let rows = usize::from(size.rows).min(grid.screen_lines());
        self.cursor = None;
        self.rows
            .resize_with(rows, || Rc::new(GridRow::new("", Vec::new(), style)));
        self.hashes.resize(rows, 0);
        let mut text = String::with_capacity(cols);
        for row in 0..rows {
            let line = Line(row as i32 - offset);
            let cells = &grid.grid()[line];
            let mut hasher = DefaultHasher::new();
            (
                self.settings.size.to_bits(),
                self.cell.0.to_bits(),
                background,
                foreground,
            )
                .hash(&mut hasher);
            text.clear();
            let mut spans: Vec<Span> = Vec::new();
            let mut fills: Vec<(u16, u16, u32)> = Vec::new();
            let mut pinned: Vec<(u16, u16, String, u32, bool, bool)> = Vec::new();
            let mut decorations: Vec<TextDecoration> = Vec::new();
            let mut col = 0;
            while col < cols {
                let cell = &cells[Column(col)];
                let flags = cell.flags;
                if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                    text.push(' ');
                    col += 1;
                    continue;
                }
                let width = if flags.contains(Flags::WIDE_CHAR) {
                    2
                } else {
                    1
                };
                let point = Point::new(line, Column(col));
                let mut fg = if matches!(cell.fg, AnsiColor::Named(NamedColor::Foreground)) {
                    foreground
                } else {
                    palette.color(cell.fg, colors)
                };
                let mut bg = if matches!(cell.bg, AnsiColor::Named(NamedColor::Background)) {
                    background
                } else {
                    palette.color(cell.bg, colors)
                };
                if flags.contains(Flags::INVERSE) {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if flags.contains(Flags::DIM) {
                    fg = dim(fg, bg);
                }
                if selection.is_some_and(|s| {
                    s.contains(point)
                        || (width == 2 && s.contains(Point::new(line, Column(col + 1))))
                }) {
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
                if point == cursor_point && shape != CursorShape::Hidden {
                    let cursor_color = colors[NamedColor::Cursor]
                        .map(|rgb| u32::from_be_bytes([0, rgb.r, rgb.g, rgb.b]))
                        .or(palette.cursor)
                        .unwrap_or(fg);
                    if shape == CursorShape::Block {
                        fg = palette
                            .cursor_text
                            .filter(|_| palette.cursor.is_some())
                            .unwrap_or(bg);
                        bg = cursor_color;
                    } else {
                        self.cursor = Some(Cursor {
                            shape,
                            color: cursor_color,
                            col: col as u16,
                            row: row as u16,
                            width: width as u16,
                        });
                    }
                }
                if bg != background {
                    match fills.last_mut() {
                        Some((_, end, color)) if *color == bg && usize::from(*end) == col => {
                            *end += width as u16;
                        }
                        _ => fills.push((col as u16, (col + width) as u16, bg)),
                    }
                }
                let character = if cell.c.is_control() || flags.contains(Flags::HIDDEN) {
                    ' '
                } else {
                    cell.c
                };
                let combining = cell.zerowidth().unwrap_or_default();
                let bold = flags.contains(Flags::BOLD);
                let italic = flags.contains(Flags::ITALIC);
                (character, combining, fg, bg, flags.bits()).hash(&mut hasher);
                if character.is_ascii() && width == 1 && combining.is_empty() {
                    text.push(character);
                    if character != ' ' && (fg != foreground || bold || italic) {
                        let start = col;
                        match spans.last_mut() {
                            Some(span)
                                if span.end as usize == start
                                    && span.color == Some(Color::srgb(fg))
                                    && span.italic == italic
                                    && span.weight == bold.then_some(700.0) =>
                            {
                                span.end += 1;
                            }
                            _ => {
                                let mut span = Span::new(start, start + 1).color(Color::srgb(fg));
                                if bold {
                                    span = span.weight(700.0);
                                }
                                span.italic = italic;
                                spans.push(span);
                            }
                        }
                    }
                } else {
                    for _ in 0..width {
                        text.push(' ');
                    }
                    let mut glyph = String::from(character);
                    glyph.extend(combining.iter());
                    pinned.push((col as u16, width as u16, glyph, fg, bold, italic));
                }
                let lines = flags & (Flags::ALL_UNDERLINES | Flags::STRIKEOUT);
                if !lines.is_empty() {
                    let range = col..col + width;
                    let color = cell
                        .underline_color()
                        .map_or(fg, |color| palette.color(color, colors));
                    if flags.contains(Flags::STRIKEOUT) {
                        decorations.push(
                            TextDecoration::strikethrough(range.clone()).color(Color::srgb(fg)),
                        );
                    }
                    let underline = TextDecoration::underline(range).color(Color::srgb(color));
                    let underline = if flags.contains(Flags::UNDERCURL) {
                        Some(underline.wavy())
                    } else if flags.contains(Flags::DOUBLE_UNDERLINE) {
                        Some(underline.double())
                    } else if flags.contains(Flags::DOTTED_UNDERLINE) {
                        Some(underline.dotted())
                    } else if flags.contains(Flags::DASHED_UNDERLINE) {
                        Some(underline.dashed())
                    } else if flags.contains(Flags::UNDERLINE) {
                        Some(underline)
                    } else {
                        None
                    };
                    decorations.extend(underline);
                }
                col += width;
            }
            let hash = hasher.finish();
            if self.hashes[row] == hash {
                continue;
            }
            self.hashes[row] = hash;
            let mut built =
                GridRow::new(text.as_str(), spans, style).color(Color::srgb(foreground));
            for (start, end, color) in fills {
                built = built.fill(start, end, Color::srgb(color));
            }
            for (col, width, glyph, fg, bold, italic) in pinned {
                let mut cell_style = style.tracking(0.0);
                if bold {
                    cell_style.weight = 700.0;
                }
                cell_style.italic = italic;
                built = built.cell(col, width, glyph, cell_style, Color::srgb(fg));
            }
            built = built.text_decorations(decorations);
            self.rows[row] = Rc::new(built);
        }
        self.background = background;
        self.foreground = foreground;
    }

    pub fn background(&self) -> Color {
        Color::srgb(self.background)
    }

    /// The terminal's element: the grid, a cursor overlay for non-block shapes,
    /// and the key, pointer and wheel handlers.
    pub fn view<S: 'static>(&self, pane: fn(&mut S) -> &mut TermPane) -> El {
        let (cw, ch) = self.cell;
        let cols = self.size.map_or(80, |size| size.cols);
        let mut surface = el()
            .key("terminal-grid")
            .absolute(PADDING, PADDING)
            .child(grid(cols, cw, ch, self.rows.clone()));
        if let Some(cursor) = self.cursor {
            let (x, y, w) = (
                f32::from(cursor.col) * cw,
                f32::from(cursor.row) * ch,
                f32::from(cursor.width) * cw,
            );
            let color = Color::srgb(cursor.color);
            let overlay = match cursor.shape {
                CursorShape::Beam => el().absolute(x, y).size(1.5, ch).fill(color),
                CursorShape::Underline => el().absolute(x, y + ch - 2.0).size(w, 2.0).fill(color),
                _ => el().absolute(x, y).size(w, ch).border(1.0, color),
            };
            surface = surface.child(overlay.key("terminal-cursor"));
        }
        let body = match &self.error {
            Some(error) => el()
                .padding(16.0)
                .child(rune::text(error.as_str()).color(Color::srgb(self.foreground))),
            None => surface,
        };
        el().key("terminal")
            .role("terminal")
            .label("Terminal")
            .focusable(true)
            .w_full()
            .h_full()
            .min_h(0.0)
            .clip_soft(0.0)
            .fill(self.background())
            .cursor(rune::Cursor::Text)
            .child(body)
            .on_layout(move |s: &mut S, rect: [f32; 4]| {
                let pane = pane(s);
                let scale = pane.scale;
                pane.layout(rect[2], rect[3], scale);
            })
            .on_key(move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| pane(s).key(ev, tx, pane))
            .on_wheel(move |s: &mut S, ev: WheelEvent, tx: &mut Tx| {
                pane(s).wheel(ev, tx);
                true
            })
            .on_drag(move |s: &mut S, drag: &mut Drag, tx: &mut Tx| pane(s).drag(drag, tx))
            .on_focus_change(move |s: &mut S, focused: bool, _: &mut Tx| {
                let pane = pane(s);
                pane.focused = focused;
                pane.hashes.clear();
                pane.refresh();
            })
    }

    pub fn set_scale(&mut self, scale: f32) {
        if (scale - self.scale).abs() > f32::EPSILON {
            self.scale = scale;
            if let Some(size) = self.size.take() {
                self.measure();
                let (w, h) = (
                    f32::from(size.cols) * self.cell.0 + PADDING * 2.0,
                    f32::from(size.rows) * self.cell.1 + PADDING * 2.0,
                );
                self.layout(w, h, scale);
            }
        }
    }

    fn mode(&self) -> TermMode {
        self.terminal
            .as_ref()
            .map(|terminal| *terminal.grid.lock().mode())
            .unwrap_or_default()
    }

    pub fn send_input(&mut self, bytes: Vec<u8>) {
        #[cfg(test)]
        self.sent.push(bytes.clone());
        if let Some(terminal) = &self.terminal {
            terminal.input(bytes);
        }
        self.refresh();
    }

    pub fn key<S: 'static>(
        &mut self,
        event: &KeyEvent,
        tx: &mut Tx,
        pane: fn(&mut S) -> &mut TermPane,
    ) -> bool {
        if let Some(shortcut) = input::shortcut(event) {
            self.shortcut(shortcut, tx, pane);
            return true;
        }
        let option_as_meta = event.mods.alt && self.settings.option_as_alt == OptionAsAlt::Both;
        match input::bytes(event, self.mode(), option_as_meta) {
            Some(bytes) => {
                self.send_input(bytes);
                true
            }
            // Leave app shortcuts (Ctrl+Tab, Ctrl+1/2, Super chords) to the window.
            None => false,
        }
    }

    pub fn shortcut<S: 'static>(
        &mut self,
        shortcut: Shortcut,
        tx: &mut Tx,
        pane: fn(&mut S) -> &mut TermPane,
    ) {
        match shortcut {
            Shortcut::Copy => {
                if let Some(text) = self.selection_text() {
                    tx.copy(text);
                }
            }
            Shortcut::Paste => tx.read_clipboard(move |s: &mut S, content, _| {
                let pane = pane(s);
                if let Some(terminal) = &pane.terminal
                    && !content.text().is_empty()
                {
                    terminal.paste(content.text());
                }
                pane.refresh();
            }),
            Shortcut::SelectAll => {
                if let Some(terminal) = &self.terminal {
                    let mut grid = terminal.grid.lock();
                    let top = grid.topmost_line();
                    let bottom = grid.bottommost_line();
                    let last = grid.last_column();
                    let mut selection = Selection::new(
                        SelectionType::Lines,
                        Point::new(top, Column(0)),
                        Side::Left,
                    );
                    selection.update(Point::new(bottom, last), Side::Right);
                    grid.selection = Some(selection);
                }
                self.refresh();
            }
            Shortcut::Grow => self.adjust_font(1.0),
            Shortcut::Shrink => self.adjust_font(-1.0),
            Shortcut::Reset => {
                if self.font_override.take().is_some() {
                    crate::dev::log(format!("Terminal: font size {}", self.config.size));
                    self.apply_font();
                }
            }
        }
    }

    fn adjust_font(&mut self, delta: f32) {
        let next = (self.font_size() + delta).clamp(MIN_FONT, MAX_FONT);
        if self.font_override == Some(next) {
            return;
        }
        self.font_override = Some(next);
        crate::dev::log(format!("Terminal: font size {next}"));
        self.apply_font();
    }

    fn apply_font(&mut self) {
        self.settings.size = self.font_size();
        self.measure();
        self.hashes.clear();
        if let Some(size) = self.size.take() {
            // Keep the pane's pixel size; the grid refits to the new cell.
            let (w, h) = (
                f32::from(size.cols) * (f32::from(size.cell_width) / self.scale) + PADDING * 2.0,
                f32::from(size.rows) * (f32::from(size.cell_height) / self.scale) + PADDING * 2.0,
            );
            self.layout(w, h, self.scale);
        }
    }

    fn selection_text(&self) -> Option<String> {
        self.terminal
            .as_ref()
            .and_then(|terminal| terminal.grid.lock().selection_to_string())
            .filter(|text| !text.is_empty())
    }

    fn cell_at(&self, x: f32, y: f32, offset: usize) -> (Point, Side) {
        let size = self.size.unwrap_or(GridSize {
            cols: 1,
            rows: 1,
            cell_width: 1,
            cell_height: 1,
        });
        let (cw, ch) = self.cell;
        let fx = ((x - PADDING) / cw).clamp(0.0, f32::from(size.cols));
        let column = (fx as usize).min(usize::from(size.cols - 1));
        let row = ((y - PADDING) / ch).clamp(0.0, f32::from(size.rows - 1)) as i32;
        let side = if fx - column as f32 >= 0.5 {
            Side::Right
        } else {
            Side::Left
        };
        (Point::new(Line(row - offset as i32), Column(column)), side)
    }

    fn drag(&mut self, drag: &mut Drag, tx: &mut Tx) {
        let Some(terminal) = &self.terminal else {
            return;
        };
        let mods = tx.mods();
        let button = tx.button();
        let mut grid = terminal.grid.lock();
        let offset = grid.grid().display_offset();
        let (point, side) = self.cell_at(drag.x, drag.y, offset);
        let mode = *grid.mode();
        let report_mouse =
            !terminal.ended() && !mods.shift && mode.intersects(TermMode::MOUSE_MODE);
        let gpui_mods = input::modifiers(mods);
        let mut copy = false;
        match drag.phase {
            Phase::Down => {
                if report_mouse && point.line.0 >= 0 {
                    if let Some(button) = input::mouse_button(button)
                        && let Some(report) =
                            mouse::mouse_button_report(point, button, gpui_mods, true, mode)
                    {
                        self.mouse_press = Some(button);
                        terminal.send(report);
                    }
                } else if button == PointerButton::Primary {
                    let kind = match drag.clicks {
                        0 | 1 => SelectionType::Simple,
                        2 => SelectionType::Semantic,
                        _ => SelectionType::Lines,
                    };
                    grid.selection = Some(Selection::new(kind, point, side));
                    self.selecting = true;
                }
                self.last_report = Some(point);
            }
            Phase::Move => {
                if self.selecting {
                    if let Some(selection) = grid.selection.as_mut() {
                        selection.update(point, side);
                    }
                } else if report_mouse && self.last_report != Some(point) {
                    self.last_report = Some(point);
                    if let Some(report) =
                        mouse::mouse_moved_report(point, self.mouse_press, gpui_mods, mode)
                    {
                        terminal.send(report);
                    }
                }
            }
            _ => {
                let finished = self.selecting;
                self.selecting = false;
                // A click without movement clears the selection, as in Vela.
                if finished
                    && grid
                        .selection
                        .as_ref()
                        .is_some_and(|selection| selection.is_empty())
                {
                    grid.selection = None;
                }
                if let Some(button) = self.mouse_press.take()
                    && let Some(report) =
                        mouse::mouse_button_report(point, button, gpui_mods, false, mode)
                {
                    terminal.send(report);
                }
                copy = finished && self.copy_on_select.unwrap_or(self.settings.copy_on_select);
            }
        }
        drop(grid);
        if copy && let Some(text) = self.selection_text() {
            tx.copy(text);
        }
        self.refresh();
    }

    fn wheel(&mut self, event: WheelEvent, _: &mut Tx) {
        let Some(terminal) = &self.terminal else {
            return;
        };
        let ch = self.cell.1;
        // Notched wheels report three lines a notch as points; trackpads report points.
        self.scroll_remainder += event.dy / ch;
        let lines = self.scroll_remainder.trunc() as i32;
        self.scroll_remainder -= lines as f32;
        if lines == 0 {
            return;
        }
        let mut grid = terminal.grid.lock();
        let mode = *grid.mode();
        let mods: Mods = event.mods;
        if !terminal.ended()
            && !mods.shift
            && mode.intersects(TermMode::MOUSE_MODE)
            && grid.grid().display_offset() == 0
        {
            let (point, _) = self.cell_at(event.x, event.y, 0);
            if let Some(reports) = mouse::scroll_report(point, lines, input::modifiers(mods), mode)
            {
                terminal.send(reports.flatten().collect::<Vec<_>>());
            }
        } else if !terminal.ended()
            && !mods.shift
            && mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL)
        {
            let key: &[u8] = match (mode.contains(TermMode::APP_CURSOR), lines > 0) {
                (true, true) => b"\x1bOA",
                (true, false) => b"\x1bOB",
                (false, true) => b"\x1b[A",
                (false, false) => b"\x1b[B",
            };
            terminal.send(key.repeat(lines.unsigned_abs() as usize));
        } else {
            grid.scroll_display(Scroll::Delta(lines));
            drop(grid);
            self.refresh();
        }
    }

    pub fn display_offset(&self) -> usize {
        self.terminal
            .as_ref()
            .map_or(0, |terminal| terminal.grid.lock().grid().display_offset())
    }

    pub fn screen_text(&self) -> String {
        self.rows
            .iter()
            .map(|row| row.text().trim_end().to_owned())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn dim(foreground: u32, background: u32) -> u32 {
    // copied from crates/vela-app/src/terminal/element.rs (`dim`).
    let channel = |shift: u32| {
        let fg = (foreground >> shift) & 255_u32;
        let bg = (background >> shift) & 255_u32;
        (fg * 2 + bg * 3) / 5
    };
    (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

/// Wakes Rune whenever the PTY marks the grid dirty, by blocking a thread on
/// the engine's own async `Redraw::wait`.
fn bridge(redraw: Arc<Redraw>, waker: rune::Waker) {
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    std::thread::Builder::new()
        .name("terminal-wake".into())
        .spawn(move || {
            let task_waker = std::task::Waker::from(Arc::new(Unpark(std::thread::current())));
            let mut cx = Context::from_waker(&task_waker);
            loop {
                let mut wait = std::pin::pin!(redraw.wait());
                while wait.as_mut().poll(&mut cx).is_pending() {
                    std::thread::park();
                }
                waker();
            }
        })
        .expect("terminal wake thread");
}
