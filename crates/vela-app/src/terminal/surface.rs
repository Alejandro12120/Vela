//! One terminal tab on Rune: cell geometry, colours, attributes, selection and
//! cursor, and its start, lifecycle, keys, pointer, wheel, IME and ended status
//! bar. Drawn as a `rune::grid`.
//!
//! Rows become `GridRow`s: one shaped line of narrow cells with styled spans,
//! plus pinned cells for wide or combined glyphs and for the bold and italic
//! families, cached by a content hash so an unchanged row keeps its shaped
//! layout.

use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Wake},
    time::{Duration, Instant},
};

use alacritty_terminal::{
    grid::{Dimensions, Scroll},
    index::{Column, Direction, Line, Point},
    selection::{Selection, SelectionType},
    term::{TermMode, cell::Flags},
    vte::ansi::{Color as AnsiColor, CursorShape, NamedColor},
};
use rune::{
    Color, Drag, El, Family, GridRow, KeyEvent, Mods, Phase, PointerButton, PointerEvent, Span,
    TextDecoration, TextStyle, Tx, WheelEvent, el, grid, row, text,
};
use vela_core::{TerminalCommand, appearance::TerminalColors, settings::TerminalColorSource};
use vela_terminal::{
    GridSize, Redraw, Terminal,
    colors::{Palette, terminal_palette},
    imported::{ImportedConfig, OptionAsAlt},
    mouse,
};

use super::input;
use crate::{
    components::{
        button::{Variant, button},
        motion,
    },
    theme::{Theme, type_},
};

/// The terminal's inset.
pub const PADDING: f32 = 6.;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Cursor {
    shape: CursorShape,
    color: u32,
    col: u16,
    row: u16,
    width: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunTarget {
    Start,
    Prompt,
    NewTab,
}

/// What a lifecycle drain found, for the tabs to act on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Lifecycle {
    /// The title or the failed state shown in the tab changed.
    pub tab_changed: bool,
    /// The shell exited cleanly: the tab closes.
    pub exited: bool,
}

/// The families each style variant draws with, as CSS lists that end in the
/// monospace fallback: regular, bold, italic and bold italic. A variant
/// without its own installed family uses the regular family with synthetic
/// weight or slant.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Fonts {
    families: [&'static str; 4],
}

impl Fonts {
    fn distinct(&self, variant: usize) -> bool {
        variant != 0 && self.families[variant] != self.families[0]
    }
}

fn leak(family: &str) -> &'static str {
    // `Family::Named` wants a static name. Families change only when the
    // configuration is (re)read, so a few bytes per reload stay allocated.
    use std::{collections::HashSet, sync::Mutex};
    static NAMES: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);
    let mut names = NAMES.lock().unwrap();
    let names = names.get_or_insert_with(HashSet::new);
    if let Some(name) = names.get(family) {
        return name;
    }
    let name: &'static str = Box::leak(family.to_owned().into_boxed_str());
    names.insert(name);
    name
}

/// How long the size has to stay before the grid takes it.
const SETTLE: Duration = Duration::from_millis(100);

/// The size a pane waits to take, and when it is woken up for it.
struct Refit {
    width: f32,
    height: f32,
    scale: f32,
    /// The height the cursor's row is kept in meanwhile.
    room: f32,
    /// When to take it, unless the size changes again.
    due: Instant,
    alarm: Instant,
}

/// What a tab calls a terminal title: the last folder of a path or the
/// command, without the `user@host:` that shells put before it. `None` when
/// there is nothing else.
fn tab_name(title: &str) -> Option<String> {
    let title = title.trim();
    let account = |text: &str| text.contains('@') && !text.contains(char::is_whitespace);
    let rest = match title.split_once(':') {
        Some((who, rest)) if account(who) => rest.trim(),
        None if account(title) => "",
        _ => title,
    };
    if rest.is_empty() {
        return None;
    }
    if !rest.starts_with(['/', '~']) {
        return Some(rest.to_owned());
    }
    let last = rest.trim_end_matches('/').rsplit('/').next();
    Some(
        last.filter(|name| !name.is_empty())
            .unwrap_or("/")
            .to_owned(),
    )
}

pub struct TermPane {
    pub id: u64,
    pub number: usize,
    title: Option<String>,
    /// The folder or command it started with, in full.
    origin: Option<String>,
    tab_state: (Option<String>, bool),
    pub(crate) terminal: Option<Terminal>,
    /// The configuration as read; `settings` is the resolved, effective copy.
    config: ImportedConfig,
    pub(crate) settings: ImportedConfig,
    imported_size: f32,
    pub(crate) palette: Palette,
    color_source: TerminalColorSource,
    glassy: bool,
    fonts: Fonts,
    scale: f32,
    cell: (f32, f32),
    tracking: f32,
    size: Option<GridSize>,
    /// When the pane last changed its size.
    resized: Option<Instant>,
    refit: Option<Refit>,
    /// The size [`TermPane::move_to`] announced, which layout then reports.
    announced: Option<GridSize>,
    /// How many rows the text went down in the grid as it was resized. The grid
    /// is drawn that much higher, so each line stays where it was on screen.
    moved: i32,
    rows: Vec<Rc<GridRow>>,
    hashes: Vec<u64>,
    cursor: Option<Cursor>,
    cursor_rect: Option<[f32; 4]>,
    background: u32,
    foreground: u32,
    selected: bool,
    focused: bool,
    window_focused: bool,
    pub(crate) marked: Option<String>,
    error: Option<String>,
    external_launch_error: Option<String>,
    pending: Vec<String>,
    ready_to_spawn: Option<TerminalCommand>,
    selecting: bool,
    mouse_press: Option<vela_terminal::input::MouseButton>,
    last_report: Option<Point>,
    scroll_remainder: f32,
    last_logged_size: Option<GridSize>,
    bridge: Option<Bridge>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl TermPane {
    pub fn new(
        id: u64,
        number: usize,
        config: &ImportedConfig,
        font_size: f32,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let mut pane = Self {
            id,
            number,
            title: None,
            origin: None,
            tab_state: (None, false),
            terminal: None,
            config: config.clone(),
            settings: config.clone(),
            imported_size: config.size,
            palette: Palette::default(),
            color_source: TerminalColorSource::default(),
            glassy: false,
            fonts: Fonts {
                families: [leak(crate::fonts::MONO_FALLBACK); 4],
            },
            scale: 1.,
            cell: (8., 16.),
            tracking: 0.,
            size: None,
            resized: None,
            refit: None,
            announced: None,
            moved: 0,
            rows: Vec::new(),
            hashes: Vec::new(),
            cursor: None,
            cursor_rect: None,
            background: 0,
            foreground: 0xffffff,
            selected: false,
            focused: false,
            window_focused: true,
            marked: None,
            error: None,
            external_launch_error: None,
            pending: Vec::new(),
            ready_to_spawn: None,
            selecting: false,
            mouse_press: None,
            last_report: None,
            scroll_remainder: 0.,
            last_logged_size: None,
            bridge: None,
            wake,
        };
        pane.set_settings(config.clone(), font_size);
        pane
    }

    pub fn key(&self) -> String {
        format!("terminal/{}", self.id)
    }

    /// The tab's name: the folder or the command it is in, from the title the
    /// shell sets or, without one, from how it started.
    pub fn label(&self) -> String {
        self.title
            .as_deref()
            .and_then(tab_name)
            .or_else(|| self.origin.as_deref().and_then(tab_name))
            .unwrap_or_else(|| format!("Terminal {}", self.number))
    }

    /// The whole title, for the tab's tooltip.
    pub fn full_title(&self) -> String {
        self.title
            .as_ref()
            .filter(|title| !title.trim().is_empty())
            .or(self.origin.as_ref())
            .cloned()
            .unwrap_or_else(|| self.label())
    }

    pub fn set_origin(&mut self, origin: String) {
        self.origin = Some(origin);
    }

    /// The terminal's `ssh` process, once it has started.
    pub fn process_id(&self) -> Option<u32> {
        self.terminal
            .as_ref()?
            .process
            .as_ref()
            .and_then(|process| process.pid())
    }

    pub fn failed(&self) -> bool {
        self.error.is_some() || self.terminal.as_ref().is_some_and(Terminal::ended)
    }

    pub fn idle(&self) -> bool {
        self.ready_to_spawn.is_none() && self.terminal.as_ref().is_none_or(Terminal::ended)
    }

    pub fn started(&self) -> bool {
        self.ready_to_spawn.is_some() || self.terminal.is_some() || self.error.is_some()
    }

    pub fn run_target(&self) -> RunTarget {
        if self.mode().contains(TermMode::ALT_SCREEN) {
            RunTarget::NewTab
        } else if self.idle() {
            RunTarget::Start
        } else {
            RunTarget::Prompt
        }
    }

    pub fn command(&mut self, command: String) {
        if self.ready_to_spawn.is_some() {
            self.pending.push(command);
        } else if let Some(terminal) = &self.terminal {
            terminal.input(command);
        }
    }

    pub fn external_launch_error(&mut self, error: String) {
        self.external_launch_error = Some(error);
    }

    /// The displayed tab state changed: a title or the failed indicator.
    fn tab_changed(&mut self) -> bool {
        let state = (
            self.title.clone().filter(|title| !title.trim().is_empty()),
            self.failed(),
        );
        if self.tab_state != state {
            self.tab_state = state;
            true
        } else {
            false
        }
    }

    /// Ends the PTY and its wake thread. True when the tab state changed.
    pub fn stop(&mut self) -> bool {
        self.close();
        self.tab_changed()
    }

    /// Ends the shell; the thread returned finishes once its process has.
    pub fn close(&mut self) -> Option<std::thread::JoinHandle<()>> {
        self.ready_to_spawn.take();
        self.title = None;
        self.stop_bridge();
        self.hashes.clear();
        // Dropping the PTY joins its I/O thread: do it off the UI thread.
        let terminal = self.terminal.take()?;
        Some(std::thread::spawn(move || drop(terminal)))
    }

    fn stop_bridge(&mut self) {
        if let Some(bridge) = self.bridge.take() {
            bridge.stop();
        }
    }

    /// Reads a new configuration, keeping the running PTY (Settings →
    /// Terminal → Reload, or a restart after the configuration changed).
    pub fn reload(&mut self, settings: ImportedConfig, font_size: f32, theme: TerminalColors) {
        self.set_settings(settings, font_size);
        self.set_palette(theme, self.color_source);
    }

    /// Window focus does not gate painting: a selected terminal on another
    /// screen keeps updating while the user works in another window.
    pub fn set_selected(&mut self, selected: bool) {
        if self.selected == selected {
            return;
        }
        self.selected = selected;
        if let Some(terminal) = &self.terminal {
            terminal.listener.redraw.visible(selected);
        }
        if selected {
            self.refresh();
        }
    }

    pub fn start(
        &mut self,
        command: TerminalCommand,
        config: &ImportedConfig,
        font_size: f32,
        theme: TerminalColors,
    ) -> bool {
        if !self.idle() {
            return false;
        }
        self.title = None;
        self.stop_bridge();
        if let Some(terminal) = self.terminal.take() {
            std::thread::spawn(move || drop(terminal));
        }
        self.marked = None;
        self.error = None;
        self.external_launch_error = None;
        self.pending.clear();
        self.last_logged_size = None;
        self.scroll_remainder = 0.;
        self.selecting = false;
        self.mouse_press = None;
        self.last_report = None;
        if *config != self.config {
            self.reload(config.clone(), font_size, theme);
        } else {
            self.set_palette(theme, self.color_source);
        }
        self.ready_to_spawn = Some(command);
        // A pane already laid out starts at once; a new one starts on its
        // first layout, once the window shows it.
        if let Some(size) = self.size {
            self.spawn_measured(size);
        }
        self.tab_changed()
    }

    /// OpenSSH sends the initial PTY size while opening the channel, so the
    /// command starts with the measured size.
    fn spawn_measured(&mut self, size: GridSize) {
        let Some(command) = self.ready_to_spawn.take() else {
            return;
        };
        let mut settings = self.settings.clone();
        settings.palette = self.palette;
        match Terminal::spawn_command(command, &settings, size) {
            Ok(terminal) => self.attach(terminal),
            Err(error) => self.error = Some(error.to_string()),
        }
        self.hashes.clear();
        self.refresh();
    }

    /// Takes over a running engine: its palette, pending commands and wake
    /// thread. Tests attach engines without a process.
    pub(crate) fn attach(&mut self, terminal: Terminal) {
        for command in self.pending.drain(..) {
            terminal.send(command);
        }
        terminal.set_palette(self.palette);
        terminal.listener.redraw.visible(self.selected);
        if let Some(input) = crate::dev::terminal_input() {
            terminal.send(input);
        }
        self.stop_bridge();
        self.bridge = Some(Bridge::start(
            terminal.listener.redraw.clone(),
            terminal.listener.lifecycle.clone(),
            self.wake.clone(),
        ));
        if let Some(size) = self.size {
            let mut terminal = terminal;
            terminal.resize(size);
            self.terminal = Some(terminal);
        } else {
            self.terminal = Some(terminal);
        }
    }

    /// Drains the engine's redraw and lifecycle signals. Returns whether the
    /// surface needs a frame and what changed for the tab.
    pub fn poll(&mut self) -> (bool, Lifecycle) {
        let fitted = self.settle_size();
        let Some(terminal) = &self.terminal else {
            return (fitted, Lifecycle::default());
        };
        let dirty = terminal.listener.redraw.drain();
        let lifecycle = terminal.listener.lifecycle.drain();
        let mut changes = Lifecycle::default();
        let mut redraw = dirty || fitted;
        if lifecycle {
            let title = terminal.listener.title.lock().unwrap().clone();
            let ended = terminal.ended();
            let clean = terminal.listener.clean_exit.load(Ordering::Acquire);
            if self.title != title {
                self.title = title;
                redraw = true;
            }
            changes.tab_changed = self.tab_changed();
            if ended {
                self.stop_bridge();
                changes.exited = clean;
                redraw = true;
            }
        }
        if redraw {
            self.refresh();
        }
        (redraw || changes.tab_changed, changes)
    }

    pub fn set_settings(&mut self, mut settings: ImportedConfig, font_size: f32) {
        self.config = settings.clone();
        let names = super::font_names();
        settings.resolve_family(names);
        if crate::dev::logging() {
            let configured = &self.config.family;
            let present = names
                .iter()
                .any(|name| crate::theme::family_key_eq(name, configured));
            let path = settings
                .path
                .as_ref()
                .map_or_else(|| "none".to_owned(), |path| path.display().to_string());
            crate::dev::log(format!(
                "Terminal: config {path}; font_family {configured}; resolved {}; installed {}",
                settings.family,
                if present { "yes" } else { "no" }
            ));
        }
        let installed = |family: &str| names.iter().any(|name| name.eq_ignore_ascii_case(family));
        self.fonts = Fonts {
            families: std::array::from_fn(|index| {
                let family = index
                    .checked_sub(1)
                    .and_then(|index| settings.variants[index].as_deref())
                    .filter(|family| installed(family))
                    .unwrap_or(&settings.family);
                crate::fonts::register_terminal(family);
                leak(&crate::fonts::mono_list(family))
            }),
        };
        self.imported_size = settings.size;
        settings.size = font_size;
        if let Some(terminal) = &self.terminal {
            terminal.reconfigure(&settings);
        }
        self.settings = settings;
        self.measure();
        self.relayout();
    }

    pub fn imported_size(&self) -> f32 {
        self.imported_size
    }

    /// Applies the shared font size.
    pub fn apply_font_size(&mut self, size: f32) {
        if self.settings.size == size {
            return;
        }
        self.settings.size = size;
        self.measure();
        self.relayout();
    }

    pub fn set_palette(&mut self, colors: TerminalColors, source: TerminalColorSource) {
        self.color_source = source;
        let palette = terminal_palette(
            source,
            self.settings.has_palette(),
            self.settings.palette,
            colors,
        );
        if self.palette != palette {
            self.palette = palette;
            if let Some(terminal) = &self.terminal {
                terminal.set_palette(palette);
            }
            self.hashes.clear();
            self.refresh();
        }
    }

    pub fn set_glassy(&mut self, glassy: bool) {
        if self.glassy != glassy {
            self.glassy = glassy;
            self.hashes.clear();
            self.refresh();
        }
    }

    /// The tab strip colours: the background and foreground the renderer
    /// uses, including imported colours and OSC overrides.
    pub fn strip_colors(&self) -> (u32, u32) {
        self.terminal.as_ref().map_or(
            (self.palette.background, self.palette.foreground),
            |terminal| {
                let grid = terminal.grid.lock();
                let colors = grid.renderable_content().colors;
                (
                    self.palette
                        .color(AnsiColor::Named(NamedColor::Background), colors),
                    self.palette
                        .color(AnsiColor::Named(NamedColor::Foreground), colors),
                )
            },
        )
    }

    pub(crate) fn style(&self) -> TextStyle {
        let mut style = TextStyle::new(self.settings.size, 400.).lh(self.cell.1);
        style.family = Family::Named(self.fonts.families[0]);
        style.features = "'calt' 0, 'liga' 0";
        style.tracking(self.tracking)
    }

    /// The cell: the monospaced advance of `M` rounded up to device pixels, and
    /// the face's line height rounded up the same way. Linux and Windows take
    /// ascent plus its signed (negative) descent, floored at the font size;
    /// macOS takes AppKit's ascent, descent and leading.
    fn measure(&mut self) {
        let size = self.settings.size;
        let mut style = TextStyle::new(size, 400.);
        style.family = Family::Named(self.fonts.families[0]);
        style.features = "'calt' 0, 'liga' 0";
        let advance = rune::text::advance("MMMMMMMMMM", style) / 10.;
        let advance = if advance > 0.5 { advance } else { size * 0.6 };
        let scale = self.scale.max(0.5);
        let width = ((advance * scale).ceil() / scale).max(1.);
        let metrics = rune::text::measure_line_metrics_with(
            "M",
            style,
            None,
            rune::text::RichLayoutOptions::default()
                .line_height_mode(rune::text::LineHeightMode::FontMetrics),
        );
        let line = metrics.first().map_or(size, |line| {
            if cfg!(target_os = "macos") {
                // AppKit: ascent + descent + leading, the metrics line.
                line.line_height
            } else {
                // The metrics line is ascent + descent + gap with the baseline
                // at gap / 2 + ascent, so 2·baseline − line is ascent − descent
                // (the signed descent added).
                let baseline = line.baseline - line.block_min;
                2. * baseline - line.line_height
            }
        });
        let height = ((line.max(size) * scale).ceil() / scale).max(1.);
        self.cell = (width, height);
        self.tracking = width - advance;
    }

    #[cfg(test)]
    pub fn cell(&self) -> (f32, f32) {
        self.cell
    }

    fn relayout(&mut self) {
        self.hashes.clear();
        if let Some(size) = self.size.take() {
            // Keep the pane's pixel size; the grid refits to the new cell.
            let (w, h) = (
                f32::from(size.cols) * (f32::from(size.cell_width) / self.scale) + PADDING * 2.,
                f32::from(size.rows) * (f32::from(size.cell_height) / self.scale) + PADDING * 2.,
            );
            self.fit(w, h, self.scale);
        }
    }

    /// The pane's laid-out size changed. While it keeps changing, as when an
    /// edge is dragged or the sidebar slides, the grid waits: each new size
    /// would make the program in it draw everything again.
    pub fn layout(&mut self, width: f32, height: f32, scale: f32) {
        let now = Instant::now();
        let announced = self.announced.take();
        if scale == self.scale && announced == Some(self.grid_for(width, height)) {
            return;
        }
        let moving = self
            .resized
            .replace(now)
            .is_some_and(|last| now - last < SETTLE);
        let shown = self.terminal.is_some() && self.size.is_some();
        if !(moving && shown) {
            self.refit = None;
            self.fit(width, height, scale);
            return;
        }
        let due = now + SETTLE;
        let alarm = match &self.refit {
            Some(refit) => refit.alarm,
            None => self.alarm(now, due),
        };
        self.refit = Some(Refit {
            width,
            height,
            scale,
            room: height,
            due,
            alarm,
        });
    }

    /// The view changed and the pane moves to this size over
    /// [`motion::MOVE`], or at once when `still`. The grid takes it once: a
    /// larger one now, to fill the pane as it opens, and a smaller one at the
    /// end, since the pane still shows the rows that go.
    pub fn move_to(&mut self, width: f32, height: f32, still: bool) {
        let Some(size) = self.size.filter(|_| self.terminal.is_some()) else {
            return;
        };
        let target = self.grid_for(width, height);
        self.refit = None;
        self.announced = Some(target);
        if target.rows >= size.rows || !self.selected || still {
            self.fit_in_place(width, height, self.scale);
            return;
        }
        let now = Instant::now();
        let due = now + motion::MOVE;
        self.refit = Some(Refit {
            width,
            height,
            scale: self.scale,
            // Whole rows, as the grid will have.
            room: f32::from(target.rows) * self.cell.1 + PADDING * 2.,
            due,
            alarm: self.alarm(now, due),
        });
    }

    /// [`fit`](Self::fit), with each line staying where it is on screen: the
    /// grid moves lines to and from its history as it changes its height.
    fn fit_in_place(&mut self, width: f32, height: f32, scale: f32) {
        let before = self.cursor_line();
        self.fit(width, height, scale);
        self.moved += self.cursor_line() - before;
    }

    fn cursor_line(&self) -> i32 {
        self.terminal.as_ref().map_or(0, |terminal| {
            let grid = terminal.grid.lock();
            grid.grid().cursor.point.line.0 + grid.grid().display_offset() as i32
        })
    }

    /// Asks for a poll at `due`.
    fn alarm(&self, now: Instant, due: Instant) -> Instant {
        let wake = self.wake.clone();
        std::thread::spawn(move || {
            std::thread::sleep(due - now);
            wake();
        });
        due
    }

    /// Fits the grid to a size that stopped changing. True when it did.
    fn settle_size(&mut self) -> bool {
        let Some(refit) = self.refit.take() else {
            return false;
        };
        let now = Instant::now();
        if now < refit.due {
            let alarm = if now >= refit.alarm {
                self.alarm(now, refit.due)
            } else {
                refit.alarm
            };
            self.refit = Some(Refit { alarm, ..refit });
            return false;
        }
        self.fit_in_place(refit.width, refit.height, refit.scale);
        true
    }

    /// How far up the rows go to keep the cursor in view while the pane is
    /// lower than its grid.
    fn lift(&self) -> f32 {
        let (Some(refit), Some([_, y, _, h])) = (&self.refit, self.cursor_rect) else {
            return 0.;
        };
        (y + h - (refit.room - PADDING * 2.)).max(0.)
    }

    /// The grid that fits a pane of this size.
    fn grid_for(&self, width: f32, height: f32) -> GridSize {
        let (cw, ch) = self.cell;
        GridSize {
            cols: ((width - PADDING * 2.) / cw).floor().clamp(2., 1000.) as u16,
            rows: ((height - PADDING * 2.) / ch).floor().clamp(1., 1000.) as u16,
            cell_width: (cw * self.scale).round() as u16,
            cell_height: (ch * self.scale).round() as u16,
        }
    }

    /// Refits the grid, starts the shell on the first layout and resizes the
    /// PTY.
    fn fit(&mut self, width: f32, height: f32, scale: f32) {
        if (scale - self.scale).abs() > f32::EPSILON {
            self.scale = scale;
            self.measure();
            self.hashes.clear();
        }
        let size = self.grid_for(width, height);
        if crate::dev::logging() && self.last_logged_size != Some(size) {
            self.last_logged_size = Some(size);
            crate::dev::log(format!("Terminal grid: {}×{}", size.cols, size.rows));
        }
        if self.size == Some(size) && self.ready_to_spawn.is_none() {
            return;
        }
        self.size = Some(size);
        if let Some(terminal) = &mut self.terminal {
            terminal.resize(size);
        }
        self.spawn_measured(size);
        self.refresh();
    }

    #[cfg(test)]
    pub fn grid_size(&self) -> Option<GridSize> {
        self.size
    }

    pub(crate) fn mode(&self) -> TermMode {
        self.terminal
            .as_ref()
            .map(|terminal| *terminal.grid.lock().mode())
            .unwrap_or_default()
    }

    /// Rebuilds the visible rows from the grid, reusing unchanged rows.
    pub fn refresh(&mut self) {
        let (Some(terminal), Some(size)) = (&self.terminal, self.size) else {
            self.background = self.palette.background;
            self.foreground = self.palette.foreground;
            self.rows.clear();
            self.hashes.clear();
            self.cursor = None;
            self.cursor_rect = None;
            return;
        };
        let palette = self.palette;
        let glassy = self.glassy;
        let fonts = self.fonts;
        let style = self.style();
        let (cw, ch) = self.cell;
        let grid = terminal.grid.lock();
        terminal.refresh_mouse(&grid);
        let content = grid.renderable_content();
        let colors = content.colors;
        let background = palette.color(AnsiColor::Named(NamedColor::Background), colors);
        let foreground = palette.color(AnsiColor::Named(NamedColor::Foreground), colors);
        let focus = self.focused && self.window_focused;
        let shape = if content.cursor.shape == CursorShape::Hidden || terminal.ended() {
            CursorShape::Hidden
        } else if focus {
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
        self.cursor_rect = None;
        self.rows
            .resize_with(rows, || Rc::new(GridRow::new("", Vec::new(), style)));
        self.hashes.resize(rows, 0);
        let mut text = String::with_capacity(cols);
        // The last pair asked for: neighbours mostly share theirs.
        let mut legible = None;
        for row in 0..rows {
            let line = Line(row as i32 - offset);
            let cells = &grid.grid()[line];
            let mut hasher = DefaultHasher::new();
            (
                self.settings.size.to_bits(),
                cw.to_bits(),
                ch.to_bits(),
                background,
                foreground,
                glassy,
            )
                .hash(&mut hasher);
            text.clear();
            let mut spans: Vec<Span> = Vec::new();
            let mut fills: Vec<(u16, u16, u32)> = Vec::new();
            let mut pinned: Vec<(u16, u16, String, u32, usize)> = Vec::new();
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
                let mut explicit = !matches!(cell.bg, AnsiColor::Named(NamedColor::Background));
                if flags.contains(Flags::INVERSE) {
                    std::mem::swap(&mut fg, &mut bg);
                    explicit = true;
                }
                // Lines and blocks join their neighbours' backgrounds, so their
                // colour stays.
                if cell.c != ' ' && !joins(cell.c) {
                    fg = match legible {
                        Some((of, on, ink)) if (of, on) == (fg, bg) => ink,
                        _ => {
                            let ink = palette.legible(fg, bg);
                            legible = Some((fg, bg, ink));
                            ink
                        }
                    };
                }
                if flags.contains(Flags::DIM) {
                    fg = palette.dim(fg, bg);
                }
                if selection.is_some_and(|s| {
                    s.contains(point)
                        || (width == 2 && s.contains(Point::new(line, Column(col + 1))))
                }) {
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
                if point == cursor_point && shape != CursorShape::Hidden {
                    self.cursor_rect =
                        Some([col as f32 * cw, row as f32 * ch, width as f32 * cw, ch]);
                    let cursor_color = colors[NamedColor::Cursor]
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
                        self.cursor = Some(Cursor {
                            shape,
                            color: cursor_color,
                            col: col as u16,
                            row: row as u16,
                            width: width as u16,
                        });
                    }
                } else if point == cursor_point {
                    // The IME still needs the caret's place.
                    self.cursor_rect =
                        Some([col as f32 * cw, row as f32 * ch, width as f32 * cw, ch]);
                }
                if bg != background || (glassy && explicit) {
                    match fills.last_mut() {
                        Some((_, end, color)) if *color == bg && usize::from(*end) == col => {
                            *end += width as u16;
                        }
                        _ => fills.push((col as u16, (col + width) as u16, bg)),
                    }
                }
                let hidden = flags.contains(Flags::HIDDEN);
                let character = if cell.c.is_control() || hidden {
                    ' '
                } else {
                    cell.c
                };
                let combining = if hidden {
                    &[][..]
                } else {
                    cell.zerowidth().unwrap_or_default()
                };
                let variant = usize::from(flags.contains(Flags::BOLD))
                    | (usize::from(flags.contains(Flags::ITALIC)) << 1);
                (character, combining, fg, bg, flags.bits(), explicit).hash(&mut hasher);
                if character.is_ascii()
                    && width == 1
                    && combining.is_empty()
                    && !fonts.distinct(variant)
                {
                    text.push(character);
                    if character != ' ' && (fg != foreground || variant != 0) {
                        let bold = variant & 1 != 0;
                        let italic = variant & 2 != 0;
                        match spans.last_mut() {
                            Some(span)
                                if span.end as usize == col
                                    && span.color == Some(Color::srgb(fg))
                                    && span.italic == italic
                                    && span.weight == bold.then_some(700.) =>
                            {
                                span.end += 1;
                            }
                            _ => {
                                let mut span = Span::new(col, col + 1).color(Color::srgb(fg));
                                if bold {
                                    span = span.weight(700.);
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
                    if character != ' ' || !combining.is_empty() {
                        let mut glyph = String::from(character);
                        glyph.extend(combining.iter());
                        pinned.push((col as u16, width as u16, glyph, fg, variant));
                    }
                }
                let lines = flags & (Flags::ALL_UNDERLINES | Flags::STRIKEOUT);
                if !lines.is_empty() && !hidden {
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
            for (col, width, glyph, fg, variant) in pinned {
                let mut cell_style = style.tracking(0.);
                cell_style.family = Family::Named(fonts.families[variant]);
                if variant & 1 != 0 && !fonts.distinct(variant) {
                    cell_style.weight = 700.;
                }
                cell_style.italic = variant & 2 != 0 && !fonts.distinct(variant);
                built = built.cell(col, width, glyph, cell_style, Color::srgb(fg));
            }
            built = built.text_decorations(decorations);
            self.rows[row] = Rc::new(built);
        }
        self.background = background;
        self.foreground = foreground;
    }

    #[cfg(test)]
    pub fn screen_text(&self) -> String {
        self.rows
            .iter()
            .map(|row| row.text().trim_end().to_owned())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The terminal: the grid with the cursor and IME overlays, the external
    /// launch error and, once the session ended, the status bar with Reopen.
    pub fn view(&self, server: &str, t: &Theme) -> El {
        let (cw, ch) = self.cell;
        let cols = self.size.map_or(80, |size| size.cols);
        // The sheet moves with the pane. The grid takes its place on it at
        // once, in the frame its rows change.
        let moved = self.moved as f32 * ch;
        let mut surface = el()
            .key(format!("{}/grid", self.key()))
            .absolute(0., -moved)
            .frame_motion(rune::Anim::INSTANT)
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
                CursorShape::Underline => el().absolute(x, y + ch - 2.).size(w, 2.).fill(color),
                _ => el().absolute(x, y).size(w, ch).border(1., color),
            };
            surface = surface.child(overlay.key(format!("{}/cursor", self.key())));
        }
        if let Some([x, y, w, h]) = self.cursor_rect
            && self.focused
        {
            // The input method's caret: its candidate window opens here and
            // the preedit text draws over the cell, underlined.
            let mut caret = el()
                .key(format!("{}/ime", self.key()))
                .absolute(x, y)
                .h(h)
                .min_w(w)
                .ime_cursor()
                .ime_option_as_alt_mode(match self.settings.option_as_alt {
                    OptionAsAlt::No => rune::OptionAsAlt::None,
                    OptionAsAlt::Left => rune::OptionAsAlt::Left,
                    OptionAsAlt::Right => rune::OptionAsAlt::Right,
                    OptionAsAlt::Both => rune::OptionAsAlt::Both,
                })
                .ime_purpose(rune::ImePurpose::Terminal);
            if let Some(marked) = &self.marked {
                let mut style = self.style().tracking(0.);
                style.family = Family::Named(self.fonts.families[0]);
                caret = caret.fill(Color::srgb(self.palette.background)).child({
                    let marked = marked.replace(['\n', '\r'], " ");
                    let len = marked.len();
                    text(marked)
                        .font(style)
                        .color(Color::srgb(self.palette.foreground))
                        .text_decoration(TextDecoration::underline(0..len))
                });
            }
            surface = surface.child(caret);
        }
        let sheet = el()
            .key(format!("{}/sheet", self.key()))
            .absolute(PADDING, PADDING + moved - self.lift())
            .child(surface);
        let surface_bg = Color::srgb(self.background);
        let mut body = el()
            .key(self.key())
            .role("terminal")
            .label(self.label())
            .focusable(true)
            .no_focus_ring()
            .grow(1.)
            .w_full()
            .min_h(0.)
            .min_w(0.)
            .clip_rounded(0.)
            .fill(if t.glassy {
                t.content(surface_bg)
            } else {
                surface_bg
            })
            .cursor(rune::Cursor::Text)
            .child(sheet);
        body = handlers(body, server.to_owned(), self.id);
        let ended = self.terminal.as_ref().is_some_and(Terminal::ended) || self.error.is_some();
        let mut column = rune::col()
            .key(format!("{}/column", self.key()))
            .child_exit(rune::Transition::none())
            .grow(1.)
            .w_full()
            .min_h(0.)
            .min_w(0.)
            .child(body);
        if let Some(error) = &self.external_launch_error {
            column = column.child(
                text(error.clone())
                    .key(format!("{}/launch-error", self.key()))
                    .font(type_::BODY)
                    .color(t.danger)
                    .px(8.)
                    .py(4.),
            );
        }
        if ended {
            let status = self
                .error
                .as_ref()
                .map(|error| format!("Couldn't open the terminal: {error}"))
                .unwrap_or_else(|| "The terminal session ended".into());
            let server = server.to_owned();
            let id = self.id;
            let mut bar = row()
                .key(format!("{}/status", self.key()))
                .h(40.)
                .w_full()
                .px(8.)
                .gap(8.)
                .items_center()
                .border_sides([1., 0., 0., 0.], t.border)
                .child(
                    text(status)
                        .font(type_::BODY)
                        .color(t.secondary_text)
                        .grow(1.)
                        .shrink()
                        .min_w(0.)
                        .truncate(),
                )
                .child(
                    button(
                        format!("{}/restart", self.key()),
                        "Reopen",
                        Variant::Secondary,
                        t,
                    )
                    .on_press(move |s: &mut crate::App, tx: &mut Tx| {
                        s.ws.restart_terminal(&server, id, tx);
                    }),
                );
            if t.glassy {
                bar = bar.fill(t.content(t.panel));
            }
            column = column.child(bar);
        }
        column
    }

    fn selection_text(&self) -> Option<String> {
        self.terminal
            .as_ref()
            .and_then(|terminal| terminal.grid.lock().selection_to_string())
            .filter(|text| !text.is_empty())
    }

    pub fn copy(&self, tx: &mut Tx) {
        if let Some(text) = self.selection_text() {
            tx.copy(text);
        }
    }

    pub fn paste(&mut self, text: &str) {
        if let Some(terminal) = &self.terminal
            && !text.is_empty()
        {
            terminal.paste(text);
        }
        self.refresh();
    }

    pub fn select_all(&mut self) {
        if let Some(terminal) = &self.terminal {
            let mut grid = terminal.grid.lock();
            let first = Point::new(Line(-(grid.history_size() as i32)), Column(0));
            let last = Point::new(
                Line(grid.screen_lines() as i32 - 1),
                Column(grid.columns() - 1),
            );
            let mut selection = Selection::new(SelectionType::Simple, first, Direction::Left);
            selection.update(last, Direction::Right);
            grid.selection = Some(selection);
        }
        self.refresh();
    }

    /// Sends key or IME bytes to the shell, clearing the selection and
    /// returning to the bottom.
    pub fn input(&mut self, bytes: impl Into<Vec<u8>>) {
        if let Some(terminal) = &self.terminal {
            terminal.input(bytes);
        }
        self.refresh();
    }

    /// The bytes a key sends; `None` leaves the key to the window.
    pub fn key_bytes(&self, event: &KeyEvent) -> Option<Vec<u8>> {
        if self.marked.is_some() {
            return None;
        }
        let option = input::option_as_meta(self.settings.option_as_alt, event.mods);
        input::bytes(event, self.mode(), option)
    }

    pub fn set_focused(&mut self, focused: bool) {
        if self.focused != focused {
            self.focused = focused;
            self.hashes.clear();
            self.refresh();
        }
    }

    pub fn set_window_focused(&mut self, focused: bool) {
        if self.window_focused != focused {
            self.window_focused = focused;
            self.hashes.clear();
            self.refresh();
        }
    }

    pub fn focused(&self) -> bool {
        self.focused
    }

    /// An IME preedit: it shows at the caret, nothing is sent yet.
    pub fn preedit(&mut self, text: &str) {
        self.marked = (!text.is_empty()).then(|| text.to_owned());
    }

    /// An IME commit: only this UTF-8 text reaches the PTY.
    pub fn commit(&mut self, text: &str) {
        self.marked = None;
        self.input(text.as_bytes().to_vec());
    }

    fn cell_at(&self, x: f32, y: f32, offset: usize) -> (Point, Direction) {
        let size = self.size.unwrap_or(GridSize {
            cols: 1,
            rows: 1,
            cell_width: 1,
            cell_height: 1,
        });
        let (cw, ch) = self.cell;
        let fx = ((x - PADDING) / cw).clamp(0., f32::from(size.cols));
        let column = (fx as usize).min(usize::from(size.cols - 1));
        let row = ((y - PADDING) / ch).clamp(0., f32::from(size.rows - 1)) as i32;
        let side = if fx - column as f32 >= 0.5 {
            Direction::Right
        } else {
            Direction::Left
        };
        (Point::new(Line(row - offset as i32), Column(column)), side)
    }

    /// Returns whether the selection finished (for Copy on Select).
    pub fn drag(&mut self, drag: &Drag, button: PointerButton, mods: Mods) -> bool {
        let Some(terminal) = &self.terminal else {
            return false;
        };
        let mut grid = terminal.grid.lock();
        let offset = grid.grid().display_offset();
        let (point, side) = self.cell_at(drag.x, drag.y, offset);
        let mode = *grid.mode();
        let report_mouse =
            !terminal.ended() && !mods.shift && mode.intersects(TermMode::MOUSE_MODE);
        let modifiers = input::modifiers(mods);
        let mut finished = false;
        match drag.phase {
            Phase::Down => {
                if report_mouse && point.line.0 >= 0 {
                    if let Some(button) = input::mouse_button(button)
                        && let Some(report) =
                            mouse::mouse_button_report(point, button, modifiers, true, mode)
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
                terminal.refresh_mouse(&grid);
                if self.selecting {
                    if let Some(selection) = grid.selection.as_mut() {
                        selection.update(point, side);
                    }
                } else if !mods.shift && !terminal.ended() && self.last_report != Some(point) {
                    self.last_report = Some(point);
                    if let Some(report) =
                        mouse::mouse_moved_report(point, self.mouse_press, modifiers, mode)
                    {
                        terminal.send(report);
                    }
                }
            }
            _ => {
                finished = self.selecting && button == PointerButton::Primary;
                if button == PointerButton::Primary {
                    self.selecting = false;
                }
                if let Some(pressed) = self.mouse_press.take_if(|pressed| {
                    input::mouse_button(button).is_none_or(|button| button == *pressed)
                }) && let Some(report) =
                    mouse::mouse_button_report(point, pressed, modifiers, false, mode)
                {
                    terminal.send(report);
                }
            }
        }
        drop(grid);
        self.refresh();
        finished
    }

    /// Pointer motion without a button: reports for any-motion mouse modes.
    pub fn hover(&mut self, event: PointerEvent, mods: Mods) {
        let Some(terminal) = &self.terminal else {
            return;
        };
        if self.selecting || self.mouse_press.is_some() {
            return;
        }
        if let Some(offset) = terminal.mouse_idle_offset() {
            if !mods.shift && !terminal.ended() {
                self.last_report = Some(self.cell_at(event.x, event.y, offset).0);
            }
            return;
        }
        let grid = terminal.grid.lock();
        terminal.refresh_mouse(&grid);
        let (point, _) = self.cell_at(event.x, event.y, grid.grid().display_offset());
        if !mods.shift && !terminal.ended() && self.last_report != Some(point) {
            self.last_report = Some(point);
            if let Some(report) =
                mouse::mouse_moved_report(point, None, input::modifiers(mods), *grid.mode())
            {
                terminal.send(report);
            }
        }
    }

    pub fn wheel(&mut self, event: WheelEvent) -> bool {
        let Some(terminal) = &self.terminal else {
            return false;
        };
        // A notch is three lines; precise deltas scroll by the cell.
        let ch = if !event.precise && cfg!(target_os = "linux") {
            crate::WHEEL_NOTCH / crate::WHEEL_LINES
        } else {
            self.cell.1
        };
        self.scroll_remainder += event.dy / ch;
        let lines = self.scroll_remainder.trunc() as i32;
        self.scroll_remainder -= lines as f32;
        if lines == 0 {
            return true;
        }
        let mut grid = terminal.grid.lock();
        let mode = *grid.mode();
        let mods = event.mods;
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
        true
    }
}

impl Drop for TermPane {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Key, pointer, wheel, focus and layout handlers. Each finds its tab again
/// by server and id, so a handler outliving its tab does nothing.
fn handlers(body: El, server: String, id: u64) -> El {
    use crate::App;
    let s1 = server.clone();
    let s2 = server.clone();
    let s3 = server.clone();
    let s4 = server.clone();
    let s6 = server.clone();
    let s7 = server.clone();
    body.on_layout_tx(move |s: &mut App, rect: [f32; 4], tx: &mut Tx| {
        let scale = tx.scale();
        s.ws.terminals_shared.scale = scale;
        if let Some(pane) = s.ws.terminal_mut(&s1, id) {
            pane.layout(rect[2], rect[3], scale);
        }
    })
    .on_key(move |s: &mut App, event: &KeyEvent, tx: &mut Tx| s.ws.terminal_key(&s2, id, event, tx))
    .on_wheel(move |s: &mut App, event: WheelEvent, _: &mut Tx| {
        s.ws.terminal_mut(&s3, id)
            .is_some_and(|pane| pane.wheel(event))
    })
    .on_drag(move |s: &mut App, drag: &mut Drag, tx: &mut Tx| {
        let (button, mods) = (tx.button(), tx.mods());
        if drag.phase == Phase::Down {
            tx.focus(format!("terminal/{id}"), false);
        }
        let Some(pane) = s.ws.terminal_mut(&s4, id) else {
            return;
        };
        let finished = pane.drag(drag, button, mods);
        let copy = finished
            && s.ws.terminal(&s4, id).is_some_and(|pane| {
                s.ws.terminals_shared
                    .copy_on_select(pane.settings.copy_on_select)
            });
        if copy && let Some(pane) = s.ws.terminal(&s4, id) {
            pane.copy(tx);
        }
    })
    .on_pointer_move_local(move |s: &mut App, event: PointerEvent, tx: &mut Tx| {
        let mods = tx.mods();
        if let Some(pane) = s.ws.terminal_mut(&s6, id) {
            pane.hover(event, mods);
        }
    })
    .on_focus_change(move |s: &mut App, focused: bool, _: &mut Tx| {
        if let Some(pane) = s.ws.terminal_mut(&s7, id) {
            pane.set_focused(focused);
        }
    })
    .on_window_focus(move |s: &mut App, focused: bool, _: &mut Tx| {
        if let Some(pane) = s.ws.terminal_mut(&server, id) {
            pane.set_window_focused(focused);
        }
    })
}

/// Box drawing, blocks and Powerline separators.
fn joins(character: char) -> bool {
    matches!(character, '\u{2500}'..='\u{259f}' | '\u{e0b0}'..='\u{e0d7}')
}

/// Wakes the UI whenever the PTY marks the grid dirty or the session's
/// lifecycle (title, exit) changes, by blocking a thread on both of the
/// engine's async `Redraw::wait`s.
struct Bridge {
    stop: Arc<AtomicBool>,
    thread: std::thread::Thread,
}

impl Bridge {
    fn start(
        redraw: Arc<Redraw>,
        lifecycle: Arc<Redraw>,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        struct Unpark(std::thread::Thread);
        impl Wake for Unpark {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
        }
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let handle = std::thread::Builder::new()
            .name("vela-terminal".into())
            .spawn(move || {
                let task = std::task::Waker::from(Arc::new(Unpark(std::thread::current())));
                let mut cx = Context::from_waker(&task);
                loop {
                    let mut content = std::pin::pin!(redraw.wait());
                    let mut life = std::pin::pin!(lifecycle.wait());
                    loop {
                        if stopped.load(Ordering::Acquire) {
                            return;
                        }
                        let a = content.as_mut().poll(&mut cx).is_ready();
                        let b = life.as_mut().poll(&mut cx).is_ready();
                        if a || b {
                            break;
                        }
                        std::thread::park();
                    }
                    wake();
                }
            })
            .expect("terminal wake thread");
        Self {
            stop,
            thread: handle.thread().clone(),
        }
    }

    fn stop(self) {
        self.stop.store(true, Ordering::Release);
        self.thread.unpark();
    }
}

#[cfg(test)]
#[path = "surface_tests.rs"]
mod tests;
