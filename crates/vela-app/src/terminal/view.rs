// Adapted from Zed crates/terminal_view/src/terminal_view.rs (v1.27.0), GPL-3.0-or-later.

use std::{borrow::Cow, cell::RefCell, ops::Range, rc::Rc};

use alacritty_terminal::{
    grid::{Dimensions, Scroll},
    index::{Column, Direction, Line, Point as CellPoint},
    selection::{Selection, SelectionType},
    term::TermMode,
};
use gpui::{
    App, Bounds, ClipboardItem, Context, EntityInputHandler, EventEmitter, FocusHandle, Font,
    FontFallbacks, FontFeatures, Global, KeyBinding, KeyDownEvent, Keystroke, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollEvent, Subscription, Task,
    UTF16Selection, Window, actions, div, font, prelude::*, px,
};
use vela_core::{appearance::TerminalColors, settings::TerminalColorSource};

use crate::{
    components::button::{Variant, button},
    dev,
    theme::Theme,
};

use super::{
    GridSize, Terminal,
    colors::{Palette, terminal_palette},
    copy_on_select,
    element::{Frame, Geometry, ShapeCache, Surface},
    font_size,
    imported::{ImportedConfig, OptionAsAlt},
    keys, mouse,
};

actions!(
    terminal,
    [
        Tab,
        BackTab,
        Escape,
        Copy,
        Paste,
        SelectAll,
        IncreaseFontSize,
        DecreaseFontSize,
        ResetFontSize,
    ]
);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", Tab, Some("Terminal")),
        KeyBinding::new("shift-tab", BackTab, Some("Terminal")),
        KeyBinding::new("escape", Escape, Some("Terminal")),
    ]);
    #[cfg(target_os = "macos")]
    cx.bind_keys([
        crate::keybindings::binding(cx, "cmd-c", Copy, Some("Terminal")),
        crate::keybindings::binding(cx, "cmd-v", Paste, Some("Terminal")),
        crate::keybindings::binding(cx, "cmd-a", SelectAll, Some("Terminal")),
        crate::keybindings::binding(cx, "cmd-+", IncreaseFontSize, Some("Terminal")),
        crate::keybindings::binding(cx, "cmd--", DecreaseFontSize, Some("Terminal")),
        crate::keybindings::binding(cx, "cmd-0", ResetFontSize, Some("Terminal")),
        crate::keybindings::binding(cx, "cmd-=", IncreaseFontSize, Some("Terminal")),
    ]);
    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([
        crate::keybindings::binding(cx, "ctrl-shift-c", Copy, Some("Terminal")),
        crate::keybindings::binding(cx, "ctrl-shift-v", Paste, Some("Terminal")),
        crate::keybindings::binding(cx, "ctrl-shift-a", SelectAll, Some("Terminal")),
        crate::keybindings::binding(cx, "ctrl-*", IncreaseFontSize, Some("Terminal")),
        crate::keybindings::binding(cx, "ctrl-+", IncreaseFontSize, Some("Terminal")),
        crate::keybindings::binding(cx, "ctrl-_", DecreaseFontSize, Some("Terminal")),
        crate::keybindings::binding(cx, "ctrl-=", ResetFontSize, Some("Terminal")),
    ]);
}

pub(super) fn should_copy(
    finished_selection: bool,
    setting: Option<bool>,
    imported_default: bool,
) -> bool {
    finished_selection && setting.unwrap_or(imported_default)
}

pub struct Restart;

pub(super) struct Marked {
    pub text: String,
    selection: Range<usize>,
}

pub struct Exited;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunTarget {
    Start,
    Prompt,
    NewTab,
}

pub struct TerminalView {
    pub number: usize,
    title: Option<String>,
    tab_state: (Option<String>, bool),
    lifecycle: Option<Task<()>>,
    pub(super) terminal: Option<Terminal>,
    pub(super) settings: ImportedConfig,
    config: ImportedConfig,
    pub(super) palette: Palette,
    color_source: TerminalColorSource,
    imported_size: f32,
    pub(super) focus: FocusHandle,
    pub(super) fonts: [Font; 4],
    pub(super) geometry: Option<Geometry>,
    pub(super) shaped: Rc<RefCell<ShapeCache>>,
    pub(super) frame: Frame,
    pub(super) ime_bounds: Option<Bounds<Pixels>>,
    pub(super) last_logged_size: Option<GridSize>,
    pub(super) marked: Option<Marked>,
    selected: bool,
    window_active: Option<bool>,
    error: Option<String>,
    external_launch_error: Option<String>,
    pending: Vec<String>,
    startup: Option<Task<()>>,
    ready_to_spawn: Option<vela_core::TerminalCommand>,
    redraw: Option<Task<()>>,
    activation: Option<Subscription>,
    scroll_remainder: f32,
    selecting: bool,
    mouse_press: Option<MouseButton>,
    last_report: Option<CellPoint>,
}

pub struct TabChanged;

impl EventEmitter<TabChanged> for TerminalView {}
impl EventEmitter<Restart> for TerminalView {}
impl EventEmitter<Exited> for TerminalView {}

impl TerminalView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        font_size::ensure(cx);
        cx.observe_global::<font_size::FontSize>(|view, cx| view.apply_font_size(cx))
            .detach();
        cx.observe_global::<FontNames>(|view, cx| {
            view.set_settings(view.config.clone(), cx);
            cx.notify();
        })
        .detach();
        let config = cx
            .try_global::<ImportedConfig>()
            .cloned()
            .unwrap_or_default();
        let mut view = Self {
            number: 1,
            title: None,
            tab_state: (None, false),
            lifecycle: None,
            terminal: None,
            settings: config.clone(),
            config: config.clone(),
            palette: Palette::default(),
            color_source: TerminalColorSource::default(),
            imported_size: config.size,
            focus: cx.focus_handle(),
            fonts: std::array::from_fn(|_| font(crate::theme::monospace())),
            geometry: None,
            shaped: Rc::default(),
            frame: Frame::default(),
            ime_bounds: None,
            last_logged_size: None,
            marked: None,
            selected: false,
            window_active: None,
            error: None,
            external_launch_error: None,
            pending: Vec::new(),
            startup: None,
            ready_to_spawn: None,
            redraw: None,
            activation: None,
            scroll_remainder: 0.,
            selecting: false,
            mouse_press: None,
            last_report: None,
        };
        view.set_settings(config, cx);
        view
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus.focus(window, cx);
    }

    pub fn label(&self) -> String {
        self.title
            .as_ref()
            .filter(|title| !title.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| format!("Terminal {}", self.number))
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
        self.startup.is_none()
            && self.ready_to_spawn.is_none()
            && self.terminal.as_ref().is_none_or(Terminal::ended)
    }

    pub fn started(&self) -> bool {
        self.startup.is_some()
            || self.ready_to_spawn.is_some()
            || self.terminal.is_some()
            || self.error.is_some()
    }

    pub fn run_target(&self) -> RunTarget {
        if self.alternate_screen() {
            RunTarget::NewTab
        } else if self.idle() {
            RunTarget::Start
        } else {
            RunTarget::Prompt
        }
    }

    pub fn alternate_screen(&self) -> bool {
        self.mode().contains(TermMode::ALT_SCREEN)
    }

    pub fn command(&mut self, command: String) {
        if self.startup.is_some() || self.ready_to_spawn.is_some() {
            self.pending.push(command);
        } else if let Some(terminal) = &self.terminal {
            terminal.input(command);
        }
    }

    // Cache the displayed state: the PTY's ended flag changes off-thread,
    // before the lifecycle callback can compare it with its previous value.
    fn notify_tab_changed(&mut self, cx: &mut Context<Self>) {
        let state = (
            self.title.clone().filter(|title| !title.trim().is_empty()),
            self.failed(),
        );
        if self.tab_state != state {
            self.tab_state = state;
            cx.emit(TabChanged);
        }
    }

    pub fn external_launch_error(&mut self, error: String, cx: &mut Context<Self>) {
        self.external_launch_error = Some(error);
        cx.notify();
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) -> Option<Task<()>> {
        self.startup.take();
        self.ready_to_spawn.take();
        self.lifecycle.take();
        self.title = None;
        self.redraw.take();
        self.shaped.borrow_mut().clear();
        let cleanup = self.drop_terminal(cx);
        self.notify_tab_changed(cx);
        cleanup
    }

    fn drop_terminal(&mut self, cx: &App) -> Option<Task<()>> {
        self.window_active = None;
        self.terminal.take().map(|terminal| {
            cx.background_executor()
                .spawn(async move { drop(terminal) })
        })
    }

    pub fn reload(&mut self, settings: ImportedConfig, window: &Window, cx: &mut Context<Self>) {
        self.set_settings(settings, cx);
        self.set_palette(Theme::current(window, cx).terminal, self.color_source);
        if self.selected && window.is_window_active() {
            cx.notify();
        }
    }

    pub fn set_selected(&mut self, selected: bool, window: &Window) {
        let window_active = window.is_window_active();
        if self.selected == selected && self.window_active == Some(window_active) {
            return;
        }
        self.selected = selected;
        self.window_active = Some(window_active);
        if let Some(terminal) = &self.terminal {
            terminal.listener.redraw.visible(selected && window_active);
        }
    }

    pub fn start(
        &mut self,
        command: vela_core::TerminalCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.idle() {
            return;
        }
        self.lifecycle.take();
        self.title = None;
        self.redraw.take();
        if let Some(cleanup) = self.drop_terminal(cx) {
            cleanup.detach();
        }
        self.marked.take();
        self.error.take();
        self.external_launch_error.take();
        self.pending.clear();
        self.last_logged_size.take();
        self.scroll_remainder = 0.;
        self.selecting = false;
        self.mouse_press = None;
        self.last_report = None;

        if self.activation.is_none() {
            self.activation = Some(cx.observe_window_activation(window, |view, window, cx| {
                view.set_selected(view.selected, window);
                if view.selected && window.is_window_active() {
                    cx.notify();
                }
            }));
        }
        if let Some(config) = cx.try_global::<ImportedConfig>()
            && *config != self.config
        {
            self.reload(config.clone(), window, cx);
        } else {
            self.set_palette(Theme::current(window, cx).terminal, self.color_source);
        }
        self.ready_to_spawn = Some(command);
        self.notify_tab_changed(cx);
        cx.notify();
    }

    /// OpenSSH sends the initial PTY size while opening the channel. Start it
    /// with the measured size so it does not race installation of SIGWINCH.
    pub(super) fn spawn_measured(
        &mut self,
        size: GridSize,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(command) = self.ready_to_spawn.take() else {
            return;
        };
        let mut settings = self.settings.clone();
        settings.palette = self.palette;
        let task = cx
            .background_executor()
            .spawn(async move { Terminal::spawn_command(command, &settings, size) });
        self.startup = Some(cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.startup.take();
                match result {
                    Ok(terminal) => {
                        let signal = terminal.listener.redraw.clone();
                        let lifecycle = terminal.listener.lifecycle.clone();
                        view.watch_lifecycle(lifecycle, window, cx);
                        for command in view.pending.drain(..) {
                            terminal.send(command);
                        }
                        terminal.set_palette(view.palette);
                        view.terminal = Some(terminal);
                        view.window_active = None;
                        view.set_selected(view.selected, window);
                        view.redraw = Some(cx.spawn_in(window, async move |view, cx| {
                            loop {
                                signal.wait().await;
                                if view
                                    .update_in(cx, |view, window, cx| {
                                        if view.selected && window.is_window_active() {
                                            let signal = signal.clone();
                                            cx.on_next_frame(window, move |view, window, cx| {
                                                if signal.drain()
                                                    && view.selected
                                                    && window.is_window_active()
                                                {
                                                    cx.notify();
                                                }
                                            });
                                        } else {
                                            signal.drain();
                                        }
                                    })
                                    .is_err()
                                {
                                    break;
                                }
                            }
                        }));
                        if let Some(input) = dev::terminal_input()
                            && let Some(terminal) = &view.terminal
                        {
                            terminal.send(input);
                        }
                    }
                    Err(error) => view.error = Some(error.to_string()),
                }
                view.notify_tab_changed(cx);
                if view.selected && window.is_window_active() {
                    cx.notify();
                }
            });
        }));
    }

    fn watch_lifecycle(
        &mut self,
        lifecycle: std::sync::Arc<super::Redraw>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.lifecycle = Some(cx.spawn_in(window, async move |view, cx| {
            loop {
                lifecycle.wait().await;
                lifecycle.drain();
                let Ok(ended) = view.update_in(cx, |view, _, cx| {
                    let Some(terminal) = &view.terminal else {
                        return true;
                    };
                    let title = terminal.listener.title.lock().unwrap().clone();
                    if view.title != title {
                        view.title = title;
                        cx.notify();
                    }
                    let ended = terminal.ended();
                    let clean_exit = terminal
                        .listener
                        .clean_exit
                        .load(std::sync::atomic::Ordering::Acquire);
                    view.notify_tab_changed(cx);
                    if ended {
                        if clean_exit {
                            cx.emit(Exited);
                        }
                        cx.notify();
                        return true;
                    }
                    false
                }) else {
                    break;
                };
                if ended {
                    break;
                }
            }
        }));
    }

    pub fn set_settings(&mut self, mut settings: ImportedConfig, cx: &mut App) {
        self.config = settings.clone();
        let fonts = cx.try_global::<FontNames>();
        let names = fonts.map_or(&[][..], |fonts| fonts.names.as_slice());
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
        let fallback = fonts.and_then(|fonts| fonts.fallback.clone());
        self.fonts = std::array::from_fn(|index| {
            let family = index
                .checked_sub(1)
                .and_then(|index| settings.variants[index].as_deref())
                .filter(|family| installed(family))
                .unwrap_or(&settings.family);
            let mut face = font(family.to_owned());
            face.features = FontFeatures::disable_ligatures();
            face.fallbacks = fallback.clone();
            if index & 1 != 0 {
                face = face.bold();
            }
            if index & 2 != 0 {
                face = face.italic();
            }
            face
        });
        self.imported_size = settings.size;
        settings.size = font_size::effective(self.imported_size, cx);
        if let Some(terminal) = &self.terminal {
            terminal.reconfigure(&settings);
        }
        self.settings = settings;
        self.geometry = None;
        self.shaped.borrow_mut().clear();
    }

    fn apply_font_size(&mut self, cx: &mut Context<Self>) {
        let size = font_size::effective(self.imported_size, cx);
        if self.settings.size == size {
            return;
        }
        self.settings.size = size;
        self.geometry = None;
        self.shaped.borrow_mut().clear();
        cx.notify();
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
        }
    }

    /// Match the renderer, including imported colors and OSC background overrides.
    /// Resolve against this frame's theme before the child view has rendered.
    pub(crate) fn strip_colors(&self, theme: Theme) -> (gpui::Rgba, gpui::Rgba) {
        let palette = terminal_palette(
            self.color_source,
            self.settings.has_palette(),
            self.settings.palette,
            theme.terminal,
        );
        let colors =
            self.terminal
                .as_ref()
                .map_or((palette.background, palette.foreground), |terminal| {
                    use alacritty_terminal::vte::ansi::{Color, NamedColor};
                    let grid = terminal.grid.lock();
                    let colors = grid.renderable_content().colors;
                    (
                        palette.color(Color::Named(NamedColor::Background), colors),
                        palette.color(Color::Named(NamedColor::Foreground), colors),
                    )
                });
        (theme.content(gpui::rgb(colors.0)), gpui::rgb(colors.1))
    }

    #[cfg(test)]
    pub fn settings(&self) -> &ImportedConfig {
        &self.settings
    }

    fn mode(&self) -> TermMode {
        self.terminal
            .as_ref()
            .map(|terminal| *terminal.grid.lock().mode())
            .unwrap_or_default()
    }

    fn key(&self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if self.marked.is_some() || event.keystroke.modifiers.platform {
            return;
        }
        let mode = self.mode();
        if let Some(bytes) = keys::keypad(mode).or_else(|| {
            keys::to_esc_str(
                &event.keystroke,
                mode,
                option_as_alt(self.settings.option_as_alt, &event.keystroke),
            )
        }) {
            self.special(bytes.as_bytes(), cx);
        }
    }

    fn special(&self, bytes: &[u8], cx: &mut Context<Self>) {
        if self.marked.is_none()
            && let Some(terminal) = &self.terminal
        {
            terminal.input(bytes);
            cx.notify();
        }
        cx.stop_propagation();
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus(window, cx);
        let (Some(terminal), Some(geometry)) = (&self.terminal, self.geometry) else {
            return;
        };
        let mut grid = terminal.grid.lock();
        let (point, side) = geometry.cell(event.position, grid.grid().display_offset());
        let mode = *grid.mode();
        if !terminal.ended()
            && !event.modifiers.shift
            && mode.intersects(TermMode::MOUSE_MODE)
            && point.line.0 >= 0
        {
            if let Some(report) =
                mouse::mouse_button_report(point, event.button, event.modifiers, true, mode)
            {
                self.mouse_press = Some(event.button);
                terminal.send(report);
            }
        } else if event.button == MouseButton::Left {
            let kind = match event.click_count {
                1 => SelectionType::Simple,
                2 => SelectionType::Semantic,
                _ => SelectionType::Lines,
            };
            grid.selection = Some(Selection::new(kind, point, side));
            self.selecting = true;
            cx.notify();
        }
        self.last_report = Some(point);
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let (Some(terminal), Some(geometry)) = (&self.terminal, self.geometry) else {
            return;
        };
        if !self.selecting
            && let Some(offset) = terminal.mouse_idle_offset()
        {
            if !event.modifiers.shift && !terminal.ended() {
                self.last_report = Some(geometry.cell(event.position, offset).0);
            }
            return;
        }
        let mut grid = terminal.grid.lock();
        terminal.refresh_mouse(&grid);
        let (point, side) = geometry.cell(event.position, grid.grid().display_offset());
        if self.selecting && event.pressed_button == Some(MouseButton::Left) {
            if let Some(selection) = grid.selection.as_mut() {
                selection.update(point, side);
                cx.notify();
            }
        } else if !event.modifiers.shift && !terminal.ended() && self.last_report != Some(point) {
            self.last_report = Some(point);
            if let Some(report) = mouse::mouse_moved_report(
                point,
                event.pressed_button,
                event.modifiers,
                *grid.mode(),
            ) {
                terminal.send(report);
            }
        }
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let finished_selection = event.button == MouseButton::Left && self.selecting;
        if event.button == MouseButton::Left {
            self.selecting = false;
        }
        if finished_selection
            && copy_on_select::enabled(self.settings.copy_on_select, cx)
            && let Some(terminal) = &self.terminal
            && let Some(text) = terminal.grid.lock().selection_to_string()
            && !text.is_empty()
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        if self.mouse_press != Some(event.button) {
            return;
        }
        self.mouse_press = None;
        let (Some(terminal), Some(geometry)) = (&self.terminal, self.geometry) else {
            return;
        };
        let grid = terminal.grid.lock();
        let (point, _) = geometry.cell(event.position, grid.grid().display_offset());
        if let Some(report) =
            mouse::mouse_button_report(point, event.button, event.modifiers, false, *grid.mode())
        {
            terminal.send(report);
        }
    }

    fn scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let (Some(terminal), Some(geometry)) = (&self.terminal, self.geometry) else {
            return;
        };
        let delta = event.delta.pixel_delta(geometry.height);
        self.scroll_remainder += delta.y / geometry.height;
        let lines = self.scroll_remainder.trunc() as i32;
        self.scroll_remainder -= lines as f32;
        if lines == 0 {
            return;
        }
        let mut grid = terminal.grid.lock();
        let mode = *grid.mode();
        if !terminal.ended()
            && !event.modifiers.shift
            && mode.intersects(TermMode::MOUSE_MODE)
            && grid.grid().display_offset() == 0
        {
            let (point, _) = geometry.cell(event.position, 0);
            if let Some(reports) = mouse::scroll_report(point, lines, event.modifiers, mode) {
                terminal.send(reports.flatten().collect::<Vec<_>>());
            }
        } else if !terminal.ended()
            && !event.modifiers.shift
            && mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL)
        {
            let bytes = scroll_key(mode.contains(TermMode::APP_CURSOR), lines);
            terminal.send_bytes(bytes);
        } else {
            grid.scroll_display(Scroll::Delta(lines));
            cx.notify();
        }
        cx.stop_propagation();
    }
}

struct FontNames {
    names: Vec<String>,
    fallback: Option<FontFallbacks>,
}
impl Global for FontNames {}

struct ResolvedFamily {
    requested: String,
    resolved: String,
}
impl Global for ResolvedFamily {}

pub(crate) fn cache_resolved_family(config: &ImportedConfig, cx: &mut App) {
    let names = cx
        .try_global::<FontNames>()
        .map_or(&[][..], |fonts| fonts.names.as_slice());
    let resolved = config.resolved_family(names).to_owned();
    cx.set_global(ResolvedFamily {
        requested: config.family.clone(),
        resolved,
    });
}

pub(crate) fn resolved_family<'a>(config: &'a ImportedConfig, cx: &'a App) -> &'a str {
    if let Some(family) = cx.try_global::<ResolvedFamily>()
        && family.requested == config.family
    {
        return &family.resolved;
    }
    let names = cx
        .try_global::<FontNames>()
        .map_or(&[][..], |fonts| fonts.names.as_slice());
    config.resolved_family(names)
}

pub(crate) fn warm_font_names(cx: &mut App) {
    let text = cx.text_system().clone();
    let load = cx.background_executor().spawn(async move {
        let names = text.all_font_names();
        let fallback = names
            .iter()
            .find(|name| name.as_str() == "Symbols Nerd Font Mono")
            .or_else(|| names.iter().find(|name| name.contains("Nerd Font")))
            .map(|name| FontFallbacks(vec![name.clone()].into()));
        FontNames { names, fallback }
    });
    cx.spawn(async move |cx| {
        let fonts = load.await;
        cx.update(|cx| {
            cx.set_global(fonts);
            if let Some(config) = cx.try_global::<ImportedConfig>().cloned() {
                cache_resolved_family(&config, cx);
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

fn scroll_key(application: bool, lines: i32) -> Cow<'static, [u8]> {
    const COUNT: usize = 64;
    const fn repeat(key: [u8; 3]) -> [u8; 3 * COUNT] {
        let mut bytes = [0; 3 * COUNT];
        let mut index = 0;
        while index < bytes.len() {
            bytes[index] = key[index % key.len()];
            index += 1;
        }
        bytes
    }
    static UP: [u8; 3 * COUNT] = repeat(*b"\x1b[A");
    static DOWN: [u8; 3 * COUNT] = repeat(*b"\x1b[B");
    static APP_UP: [u8; 3 * COUNT] = repeat(*b"\x1bOA");
    static APP_DOWN: [u8; 3 * COUNT] = repeat(*b"\x1bOB");
    let keys = match (application, lines > 0) {
        (true, true) => &APP_UP,
        (true, false) => &APP_DOWN,
        (false, true) => &UP,
        (false, false) => &DOWN,
    };
    let count = lines.unsigned_abs() as usize;
    if count <= COUNT {
        Cow::Borrowed(&keys[..count * 3])
    } else {
        Cow::Owned(keys[..3].repeat(count))
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(window, cx);
        self.set_palette(theme.terminal, self.color_source);
        let ended = self.terminal.as_ref().is_some_and(Terminal::ended) || self.error.is_some();
        let status = self
            .error
            .as_ref()
            .map(|error| format!("Couldn't open the terminal: {error}"))
            .unwrap_or_else(|| "The terminal session ended".into());
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .track_focus(&self.focus)
            .key_context("Terminal")
            .on_key_down(cx.listener(|view, event, _, cx| view.key(event, cx)))
            .on_action(cx.listener(|view, _: &Tab, _, cx| view.special(b"\t", cx)))
            .on_action(cx.listener(|view, _: &BackTab, _, cx| view.special(b"\x1b[Z", cx)))
            .on_action(cx.listener(|view, _: &Escape, _, cx| view.special(b"\x1b", cx)))
            .on_action(cx.listener(|view, _: &Copy, _, cx| {
                if let Some(text) = view
                    .terminal
                    .as_ref()
                    .and_then(|term| term.grid.lock().selection_to_string())
                {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            }))
            .on_action(cx.listener(|view, _: &Paste, _, cx| {
                if let Some(terminal) = &view.terminal
                    && let Some(text) = cx.read_from_clipboard().and_then(|item| item.text())
                {
                    terminal.paste(&text);
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|view, _: &SelectAll, _, cx| {
                if let Some(terminal) = &view.terminal {
                    let mut grid = terminal.grid.lock();
                    let first = CellPoint::new(Line(-(grid.history_size() as i32)), Column(0));
                    let last = CellPoint::new(
                        Line(grid.screen_lines() as i32 - 1),
                        Column(grid.columns() - 1),
                    );
                    let mut selection =
                        Selection::new(SelectionType::Simple, first, Direction::Left);
                    selection.update(last, Direction::Right);
                    grid.selection = Some(selection);
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|view, _: &IncreaseFontSize, _, cx| {
                font_size::increase(cx, view.imported_size);
            }))
            .on_action(cx.listener(|view, _: &DecreaseFontSize, _, cx| {
                font_size::decrease(cx, view.imported_size);
            }))
            .on_action(cx.listener(|view, _: &ResetFontSize, _, cx| {
                font_size::reset(cx, view.imported_size);
            }))
            .child(
                div()
                    .id("terminal-surface")
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
                    .on_mouse_down(MouseButton::Right, cx.listener(Self::mouse_down))
                    .on_mouse_down(MouseButton::Middle, cx.listener(Self::mouse_down))
                    .on_mouse_move(cx.listener(Self::mouse_move))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
                    .on_mouse_up(MouseButton::Right, cx.listener(Self::mouse_up))
                    .on_mouse_up(MouseButton::Middle, cx.listener(Self::mouse_up))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
                    .on_mouse_up_out(MouseButton::Right, cx.listener(Self::mouse_up))
                    .on_mouse_up_out(MouseButton::Middle, cx.listener(Self::mouse_up))
                    .on_scroll(cx.listener(Self::scroll))
                    .child(Surface(cx.entity())),
            )
            .when_some(self.external_launch_error.clone(), |view, error| {
                view.child(div().px_2().py_1().text_color(theme.danger).child(error))
            })
            .when(ended, |view| {
                view.child(
                    div()
                        .flex_none()
                        .h(px(40.))
                        .px_2()
                        .flex()
                        .items_center()
                        .gap_2()
                        .when(theme.glassy, |status| status.bg(theme.content(theme.panel)))
                        .border_t_1()
                        .border_color(theme.border)
                        .text_color(theme.secondary_text)
                        .child(div().min_w_0().flex_1().truncate().child(status))
                        .child(button(
                            "terminal-restart",
                            "Reopen",
                            Variant::Secondary,
                            theme,
                            cx.listener(|_, _, _, cx| cx.emit(Restart)),
                        )),
                )
            })
    }
}

impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let text: Vec<_> = self.marked.as_ref()?.text.encode_utf16().collect();
        let range = range.start.min(text.len())..range.end.min(text.len());
        *adjusted = Some(range.clone());
        Some(String::from_utf16_lossy(text.get(range)?))
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self
                .marked
                .as_ref()
                .map_or(0..0, |marked| marked.selection.clone()),
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        Some(0..self.marked.as_ref()?.text.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked.take();
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked.take();
        if let Some(terminal) = &self.terminal {
            terminal.input(text);
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if text.is_empty() {
            self.marked = None;
        } else {
            self.marked = Some(Marked {
                text: text.into(),
                selection: selection.unwrap_or(0..0),
            });
        }
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        self.ime_bounds
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

fn option_as_alt(option: OptionAsAlt, key: &Keystroke) -> bool {
    if !key.modifiers.alt {
        return false;
    }
    match option {
        OptionAsAlt::No => false,
        OptionAsAlt::Both => true,
        OptionAsAlt::Left => keys::native_key().is_some_and(|(_, flags)| flags & 0x20 != 0),
        OptionAsAlt::Right => keys::native_key().is_some_and(|(_, flags)| flags & 0x40 != 0),
    }
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::event::EventListener;
    use std::{
        sync::{Arc, Mutex},
        time::Duration,
    };

    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, point};

    use super::*;
    use crate::{file_workspace::SessionView, workspace::ShowFiles};

    #[gpui::test]
    fn tab_label_falls_back_and_spawn_errors_remain_visible(cx: &mut TestAppContext) {
        let view = cx.new(TerminalView::new);
        view.update(cx, |view, _| {
            view.number = 7;
            assert_eq!(view.label(), "Terminal 7");
            view.title = Some("remote build".into());
            assert_eq!(view.label(), "remote build");
            view.title = Some(String::new());
            assert_eq!(view.label(), "Terminal 7");
            view.error = Some("spawn failed".into());
            assert!(view.failed());
            assert!(view.started());
        });
    }

    #[gpui::test]
    fn tab_changes_ignore_output_and_redraw_but_report_titles_exit_and_spawn_error(
        cx: &mut TestAppContext,
    ) {
        let (_, terminal, _, cx) = open(cx);
        let changes = Rc::new(std::cell::Cell::new(0));
        terminal.update_in(cx, |view, window, cx| {
            let changes = changes.clone();
            cx.subscribe(&terminal, move |_, _, _: &TabChanged, _| {
                changes.set(changes.get() + 1);
            })
            .detach();
            let lifecycle = view.terminal.as_ref().unwrap().listener.lifecycle.clone();
            view.watch_lifecycle(lifecycle, window, cx);
        });
        cx.run_until_parked();
        terminal.update(cx, |view, cx| {
            let child = view.terminal.as_ref().unwrap();
            let mut parser: alacritty_terminal::vte::ansi::Processor =
                alacritty_terminal::vte::ansi::Processor::new();
            parser.advance(&mut *child.grid.lock(), b"ordinary PTY output\r\n");
            child
                .listener
                .send_event(alacritty_terminal::event::Event::Wakeup);
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(changes.get(), 0);
        for (title, expected) in [("build", 1), ("build", 1), ("", 2)] {
            terminal.update(cx, |view, _| {
                view.terminal
                    .as_ref()
                    .unwrap()
                    .listener
                    .send_event(alacritty_terminal::event::Event::Title(title.into()));
            });
            cx.run_until_parked();
            assert_eq!(changes.get(), expected);
        }
        terminal.update(cx, |view, _| {
            view.terminal.as_ref().unwrap().listener.finish()
        });
        cx.run_until_parked();
        assert_eq!(changes.get(), 3);
        terminal.update_in(cx, |view, window, cx| {
            view.start(
                vela_core::TerminalCommand {
                    program: std::env::temp_dir().join("vela-nonexistent-tab-test-program"),
                    args: Vec::new(),
                    env: Vec::new(),
                },
                window,
                cx,
            );
            view.spawn_measured(GridSize::INITIAL, window, cx);
        });
        cx.run_until_parked();
        // Restart clears the failed indicator, then the spawn failure sets it.
        assert_eq!(changes.get(), 5);
        terminal.read_with(cx, |view, _| assert!(view.error.is_some()));
    }

    #[test]
    fn copy_on_select_needs_a_finished_selection_and_a_enabled_setting() {
        assert!(!should_copy(false, Some(true), true));
        assert!(should_copy(true, Some(true), false));
        assert!(!should_copy(true, Some(false), true));
        assert!(should_copy(true, None, true));
        assert!(!should_copy(true, None, false));
    }

    type Sink = Arc<Mutex<Vec<u8>>>;

    struct Host {
        terminal: Entity<TerminalView>,
        view: SessionView,
        tab_actions: Vec<&'static str>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .flex()
                .key_context("Workspace")
                .on_action(
                    cx.listener(|host, _: &crate::workspace::NewTerminal, _, _| {
                        host.tab_actions.push("new")
                    }),
                )
                .on_action(
                    cx.listener(|host, _: &crate::workspace::CloseTerminal, _, _| {
                        host.tab_actions.push("close")
                    }),
                )
                .on_action(
                    cx.listener(|host, _: &crate::workspace::NextTerminal, _, _| {
                        host.tab_actions.push("next")
                    }),
                )
                .on_action(
                    cx.listener(|host, _: &crate::workspace::PreviousTerminal, _, _| {
                        host.tab_actions.push("previous")
                    }),
                )
                .on_action(cx.listener(|host, _: &ShowFiles, _, cx| {
                    host.view = SessionView::Files;
                    cx.notify();
                }))
                .when(self.view == SessionView::Terminal, |host| {
                    host.child(self.terminal.clone())
                })
        }
    }

    fn open(
        cx: &mut TestAppContext,
    ) -> (
        Entity<Host>,
        Entity<TerminalView>,
        Sink,
        &mut VisualTestContext,
    ) {
        cx.update(|cx| {
            crate::workspace::bind_keys(cx);
            bind_keys(cx);
        });
        let sink = Sink::default();
        let (host, cx) = cx.add_window_view({
            let sink = sink.clone();
            move |window, cx| {
                let terminal = cx.new(|cx| {
                    let mut view = TerminalView::new(cx);
                    let mut terminal = Terminal::new(&view.settings, GridSize::INITIAL);
                    terminal.sink = Some(sink);
                    view.terminal = Some(terminal);
                    view.focus(window, cx);
                    view
                });
                Host {
                    terminal,
                    view: SessionView::Terminal,
                    tab_actions: Vec::new(),
                }
            }
        });
        cx.run_until_parked();
        let terminal = host.read_with(cx, |host, _| host.terminal.clone());
        (host, terminal, sink, cx)
    }

    #[gpui::test]
    fn running_files_starts_idle_uses_prompt_and_allocates_for_alternate_screen(
        cx: &mut TestAppContext,
    ) {
        let (_, terminal, _, cx) = open(cx);
        terminal.update(cx, |view, cx| {
            assert_eq!(view.run_target(), RunTarget::Prompt);
            view.terminal.as_ref().unwrap().grid.lock().swap_alt();
            assert_eq!(view.run_target(), RunTarget::NewTab);
            view.terminal.as_ref().unwrap().grid.lock().swap_alt();
            assert_eq!(view.run_target(), RunTarget::Prompt);
            if let Some(cleanup) = view.stop(cx) {
                cleanup.detach();
            }
            assert_eq!(view.run_target(), RunTarget::Start);
        });
    }

    #[gpui::test]
    fn tab_shortcuts_are_consumed_in_terminal_context(cx: &mut TestAppContext) {
        let (host, _, sink, cx) = open(cx);
        #[cfg(target_os = "macos")]
        cx.simulate_keystrokes("cmd-t cmd-w ctrl-tab ctrl-shift-tab cmd-shift-] cmd-shift-[");
        #[cfg(not(target_os = "macos"))]
        cx.simulate_keystrokes(
            "ctrl-shift-t ctrl-shift-w ctrl-tab ctrl-shift-tab ctrl-pagedown ctrl-pageup",
        );
        host.read_with(cx, |host, _| {
            assert_eq!(
                host.tab_actions,
                ["new", "close", "next", "previous", "next", "previous"]
            )
        });
        assert!(sink.lock().unwrap().is_empty());
    }

    #[cfg(unix)]
    #[gpui::test]
    fn hidden_clean_exit_emits_close_but_failure_and_spawn_error_stay(cx: &mut TestAppContext) {
        use std::os::unix::process::ExitStatusExt;
        let (_, terminal, _, cx) = open(cx);
        let changes = Rc::new(std::cell::Cell::new(0));
        let exits = Rc::new(std::cell::Cell::new(0));
        terminal.update(cx, |_, cx| {
            let changes = changes.clone();
            cx.subscribe(&terminal, move |_, _, _: &TabChanged, _| {
                changes.set(changes.get() + 1);
            })
            .detach();
            let exits = exits.clone();
            cx.subscribe(&terminal, move |_, _, _: &Exited, _| {
                exits.set(exits.get() + 1)
            })
            .detach();
        });
        for (status, closes) in [(0, true), (256, false)] {
            terminal.update_in(cx, |view, window, cx| {
                if let Some(cleanup) = view.stop(cx) {
                    cleanup.detach();
                }
                let child = Terminal::new(&view.settings, GridSize::INITIAL);
                let lifecycle = child.listener.lifecycle.clone();
                view.terminal = Some(child);
                view.set_selected(false, window);
                view.watch_lifecycle(lifecycle, window, cx);
            });
            cx.run_until_parked();
            let before = exits.get();
            let changes_before = changes.get();
            terminal.update(cx, |view, _| {
                let listener = &view.terminal.as_ref().unwrap().listener;
                listener.send_event(alacritty_terminal::event::Event::Title(
                    "background task".into(),
                ));
                listener.send_event(alacritty_terminal::event::Event::ChildExit(
                    std::process::ExitStatus::from_raw(status),
                ));
                listener.finish();
            });
            cx.run_until_parked();
            assert_eq!(exits.get() - before, usize::from(closes));
            // Title and ended state may coalesce into one lifecycle callback.
            assert!(changes.get() > changes_before);
            terminal.read_with(cx, |view, _| assert_eq!(view.label(), "background task"));
        }
        terminal.update(cx, |view, cx| {
            if let Some(cleanup) = view.stop(cx) {
                cleanup.detach();
            }
            view.error = Some("spawn failed".into());
            assert!(view.failed());
            assert!(view.started());
        });
        cx.run_until_parked();
        assert_eq!(exits.get(), 1);
    }

    /// A program that keeps the PTY open: `cat` on Unix, an idle `cmd.exe`
    /// on Windows.
    fn idle_shell() -> (String, Vec<std::ffi::OsString>) {
        #[cfg(unix)]
        {
            ("/bin/cat".into(), Vec::new())
        }
        #[cfg(windows)]
        {
            let cmd = vela_core::platform::system_tool("cmd.exe");
            (
                cmd.to_string_lossy().into_owned(),
                vec!["/D".into(), "/Q".into(), "/K".into()],
            )
        }
    }

    /// Prints `hola` and stays open for a moment.
    fn hola_shell() -> (String, Vec<std::ffi::OsString>) {
        #[cfg(unix)]
        {
            (
                "/bin/sh".into(),
                vec!["-c".into(), "printf 'hola\\n'; sleep 0.5".into()],
            )
        }
        #[cfg(windows)]
        {
            let cmd = vela_core::platform::system_tool("cmd.exe");
            (
                cmd.to_string_lossy().into_owned(),
                vec![
                    "/D".into(),
                    "/C".into(),
                    "echo hola& ping -n 2 127.0.0.1 >NUL".into(),
                ],
            )
        }
    }

    #[gpui::test]
    fn changing_colors_updates_a_running_pty_palette(cx: &mut TestAppContext) {
        let (_, terminal, _, cx) = open(cx);
        let grid = terminal.update(cx, |view, _| {
            let (program, args) = idle_shell();
            let child = Terminal::spawn(&program, args, &view.settings, GridSize::INITIAL)
                .expect("start an isolated PTY");
            let grid = child.grid.clone();
            view.terminal = Some(child);
            grid
        });

        cx.update(|_, cx| {
            let mut appearance = crate::appearance::Appearance::default();
            appearance.set_settings(vela_core::appearance::AppearanceSettings {
                scheme: vela_core::appearance::Scheme::Dark,
                dark_theme: "bosque".into(),
                ..Default::default()
            });
            cx.set_global(appearance);
            cx.refresh_windows();
        });
        cx.run_until_parked();

        terminal.read_with(cx, |view, _| {
            let child = view.terminal.as_ref().unwrap();
            assert!(Arc::ptr_eq(&child.grid, &grid));
            assert!(!child.ended());
            assert_eq!(view.palette.background, 0x171f1b);
            assert_eq!(
                child.listener.io.lock().unwrap().palette.background,
                0x171f1b
            );
        });

        terminal.update_in(cx, |view, window, cx| {
            let mut kitty = view.settings().clone();
            kitty.palette.set("color1", "#113355");
            view.reload(kitty, window, cx);
            // A standalone view normally refreshes when selected. In Workspace the
            // existing selected terminal is notified by its window on palette change.
            cx.notify();
        });
        cx.run_until_parked();
        terminal.read_with(cx, |view, _| {
            assert!(Arc::ptr_eq(&view.terminal.as_ref().unwrap().grid, &grid));
            assert_eq!(view.palette.ansi[1], 0x113355);
            assert_eq!(view.palette.background, 0x171f1b);
        });

        terminal.update_in(cx, |view, window, cx| {
            let theme = Theme::current(window, cx);
            let kitty = ImportedConfig {
                path: Some("kitty.conf".into()),
                ..view.settings().clone()
            };
            view.set_palette(theme.terminal, TerminalColorSource::Imported);
            assert_eq!(view.palette.background, 0x171f1b);

            view.reload(kitty.clone(), window, cx);
            assert_eq!(view.palette, kitty.palette);
            view.reload(ImportedConfig::default(), window, cx);
            assert_eq!(view.palette.background, 0x171f1b);
            view.reload(kitty.clone(), window, cx);
            assert_eq!(view.palette, kitty.palette);

            let child = view.terminal.as_ref().unwrap();
            assert!(Arc::ptr_eq(&child.grid, &grid));
            assert_eq!(child.listener.io.lock().unwrap().palette, kitty.palette);
        });
    }
    #[gpui::test]
    fn keyboard_routes_control_text_and_workspace_shortcuts(cx: &mut TestAppContext) {
        let (host, _, sink, cx) = open(cx);
        cx.simulate_input("a");
        #[cfg(target_os = "macos")]
        let copy = "cmd-c";
        #[cfg(not(target_os = "macos"))]
        let copy = "ctrl-shift-c";
        cx.simulate_keystrokes(&format!("tab escape enter ctrl-c {copy}"));
        assert_eq!(*sink.lock().unwrap(), b"a\t\x1b\r\x03");
        cx.simulate_keystrokes("secondary-1");
        assert!(host.read_with(cx, |host, _| host.view == SessionView::Files));
        assert_eq!(*sink.lock().unwrap(), b"a\t\x1b\r\x03");
    }

    #[gpui::test]
    fn ime_sends_only_the_utf8_commit(cx: &mut TestAppContext) {
        let (_, terminal, sink, cx) = open(cx);
        terminal.update_in(cx, |view, window, cx| {
            view.replace_and_mark_text_in_range(None, "´", Some(1..1), window, cx);
            assert!(sink.lock().unwrap().is_empty());
            assert_eq!(view.marked_text_range(window, cx), Some(0..1));
            view.replace_text_in_range(None, "é", window, cx);
        });
        assert_eq!(*sink.lock().unwrap(), "é".as_bytes());
    }

    #[cfg(target_os = "macos")]
    const GROW_SPANISH: &str = "cmd-+";
    #[cfg(not(target_os = "macos"))]
    const GROW_SPANISH: &str = "ctrl-*";
    #[cfg(target_os = "macos")]
    const GROW_US: &str = "cmd-=";
    #[cfg(not(target_os = "macos"))]
    const GROW_US: &str = "ctrl-+";
    #[cfg(target_os = "macos")]
    const SHRINK: &str = "cmd--";
    #[cfg(not(target_os = "macos"))]
    const SHRINK: &str = "ctrl-_";
    #[cfg(target_os = "macos")]
    const RESET: &str = "cmd-0";
    #[cfg(not(target_os = "macos"))]
    const RESET: &str = "ctrl-=";

    fn size(cx: &mut VisualTestContext, terminal: &Entity<TerminalView>) -> f32 {
        terminal.read_with(cx, |view, _| view.settings.size)
    }

    #[gpui::test]
    fn font_size_shortcuts_grow_shrink_and_reset(cx: &mut TestAppContext) {
        let (_, terminal, sink, cx) = open(cx);
        let base = size(cx, &terminal);
        cx.simulate_keystrokes(GROW_SPANISH);
        assert_eq!(size(cx, &terminal), base + 1.);
        cx.simulate_keystrokes(SHRINK);
        assert_eq!(size(cx, &terminal), base);
        cx.simulate_keystrokes(GROW_US);
        assert_eq!(size(cx, &terminal), base + 1.);
        cx.simulate_keystrokes(RESET);
        assert_eq!(size(cx, &terminal), base);
        assert!(sink.lock().unwrap().is_empty());
    }

    #[gpui::test]
    fn font_size_clamps_at_both_ends(cx: &mut TestAppContext) {
        let (_, terminal, _, cx) = open(cx);
        cx.simulate_keystrokes(&vec![GROW_SPANISH; 60].join(" "));
        assert_eq!(size(cx, &terminal), 48.);
        cx.simulate_keystrokes(&vec![SHRINK; 60].join(" "));
        assert_eq!(size(cx, &terminal), 6.);
        cx.simulate_keystrokes(RESET);
        assert_eq!(size(cx, &terminal), 11.);
    }

    #[gpui::test]
    fn font_size_reset_uses_imported_size_outside_clamp(cx: &mut TestAppContext) {
        let (_, terminal, _, cx) = open(cx);
        for base in [4.5, 60.] {
            terminal.update_in(cx, |view, _, cx| {
                view.imported_size = base;
                view.apply_font_size(cx);
                assert_eq!(view.settings.size, base);
            });
            cx.simulate_keystrokes(GROW_SPANISH);
            assert_eq!(size(cx, &terminal), base.clamp(6., 48.));
            cx.simulate_keystrokes(RESET);
            assert_eq!(size(cx, &terminal), base);
        }
    }

    struct PairHost {
        terminals: [Entity<TerminalView>; 2],
    }

    impl Render for PairHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .flex()
                .key_context("Workspace")
                .child(self.terminals[0].clone())
                .child(self.terminals[1].clone())
        }
    }

    #[gpui::test]
    fn font_size_applies_to_all_terminals_and_new_ones(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::workspace::bind_keys(cx);
            bind_keys(cx);
        });
        let sink = Sink::default();
        let (host, cx) = cx.add_window_view({
            let sink = sink.clone();
            move |window, cx| {
                let second = cx.new(|cx| {
                    let mut view = TerminalView::new(cx);
                    let mut terminal = Terminal::new(&view.settings, GridSize::INITIAL);
                    terminal.sink = Some(sink.clone());
                    view.terminal = Some(terminal);
                    view
                });
                let first = cx.new(|cx| {
                    let mut view = TerminalView::new(cx);
                    let mut terminal = Terminal::new(&view.settings, GridSize::INITIAL);
                    terminal.sink = Some(sink.clone());
                    view.terminal = Some(terminal);
                    view.focus(window, cx);
                    view
                });
                PairHost {
                    terminals: [first, second],
                }
            }
        });
        cx.run_until_parked();
        let terminals = host.read_with(cx, |host, _| host.terminals.clone());
        cx.simulate_keystrokes(GROW_SPANISH);
        assert_eq!(size(cx, &terminals[0]), 12.);
        assert_eq!(size(cx, &terminals[1]), 12.);
        let later = cx.update(|_, cx| cx.new(TerminalView::new));
        assert_eq!(later.read_with(cx, |view, _| view.settings.size), 12.);
        cx.simulate_keystrokes(RESET);
        assert_eq!(size(cx, &terminals[0]), 11.);
        assert_eq!(size(cx, &terminals[1]), 11.);
    }

    #[gpui::test]
    fn unshifted_ctrl_minus_and_zero_are_not_bound(cx: &mut TestAppContext) {
        let (_, terminal, sink, cx) = open(cx);
        cx.simulate_keystrokes("ctrl-- ctrl-0");
        assert_eq!(size(cx, &terminal), 11.);
        assert!(sink.lock().unwrap().is_empty());
    }

    #[gpui::test]
    fn dragging_over_output_copies_it_when_enabled(cx: &mut TestAppContext) {
        let (_, terminal, _, cx) = open(cx);
        cx.update(|_, cx| copy_on_select::set(Some(true), cx));
        let (program, args) = hola_shell();
        let child = Terminal::spawn(
            &program,
            args,
            &ImportedConfig::default(),
            GridSize::INITIAL,
        )
        .unwrap();
        terminal.update_in(cx, |view, _, cx| {
            view.terminal = Some(child);
            cx.notify();
        });
        cx.run_until_parked();
        let mut ready = false;
        for _ in 0..50 {
            cx.run_until_parked();
            ready = terminal.read_with(cx, |view, _| {
                view.terminal.as_ref().is_some_and(|terminal| {
                    terminal
                        .grid
                        .lock()
                        .grid()
                        .display_iter()
                        .map(|item| item.cell.c)
                        .collect::<String>()
                        .contains("hola")
                })
            });
            if ready {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(ready, "the shell output never reached the grid");
        // ConPTY can repaint the screen after the first resize, briefly
        // leaving the selected row empty, so retry until the output settles.
        let mut copied = None;
        for _ in 0..50 {
            let (origin, width, height) = terminal.read_with(cx, |view, _| {
                let geometry = view.geometry.unwrap();
                (geometry.origin, geometry.width, geometry.height)
            });
            let start = point(origin.x + px(1.), origin.y + height / 2.);
            let end = point(origin.x + width * 4. + px(1.), origin.y + height / 2.);
            cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
            copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
            if copied.as_deref() == Some("hola") {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
            cx.run_until_parked();
        }
        assert_eq!(copied.as_deref(), Some("hola"));
    }

    #[gpui::test]
    fn larger_font_shrinks_grid(cx: &mut TestAppContext) {
        let (_, terminal, _, cx) = open(cx);
        let before = terminal.read_with(cx, |view, _| {
            let terminal = view.terminal.as_ref().unwrap();
            (terminal.size.cols, terminal.size.rows)
        });
        cx.simulate_keystrokes(GROW_SPANISH);
        cx.run_until_parked();
        let after = terminal.read_with(cx, |view, _| {
            let terminal = view.terminal.as_ref().unwrap();
            (terminal.size.cols, terminal.size.rows)
        });
        assert!(after.0 < before.0, "cols {before:?} -> {after:?}");
        assert!(after.1 < before.1, "rows {before:?} -> {after:?}");
        let grid = terminal.read_with(cx, |view, _| {
            let terminal = view.terminal.as_ref().unwrap();
            let grid = terminal.grid.lock();
            (grid.columns(), grid.screen_lines())
        });
        assert_eq!(grid.0, usize::from(after.0));
        assert_eq!(grid.1, usize::from(after.1));
    }
}
