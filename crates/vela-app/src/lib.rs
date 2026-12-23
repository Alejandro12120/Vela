//! Vela's desktop UI, on the Rune toolkit.

mod activity;
mod components;
mod details;
mod dev;
mod dialogs;
mod dock;
mod external_terminal;
mod files;
mod first_run;
mod fonts;
mod form;
pub mod heap;
mod icons;
mod keys;
#[cfg(all(target_os = "macos", not(test)))]
mod macos;
mod mcp;
mod palette;
mod security;
mod server_icons;
mod server_search;
mod settings;
mod sidebar;
mod terminal;
mod theme;
mod worker;
mod workspace;

use std::{
    cell::Cell,
    time::{Duration, Instant},
};

use rune::{
    AppSpec, Cx, El, FrameOutcome, Ime, Key, KeyEvent, MaterialParams, QuitCleanup, SystemMaterial,
    Titlebar, Tx, Waker, WindowBackdrop, col, el, row, text,
};
use vela_core::appearance::TerminalColors;

use crate::{
    components::session_switch::SessionView,
    theme::{Appearance, Theme},
    workspace::{Connection, Workspace},
};

/// Three lines of the window's 18 pt line height for each mouse-wheel notch on
/// Linux; Rune's default there is 120 pt.
pub const WHEEL_LINES: f32 = 3.;
pub const WHEEL_NOTCH: f32 = WHEEL_LINES * theme::type_::LINE;

/// The window's default and minimum size.
pub const WINDOW: (f32, f32) = (1100., 700.);
pub const MIN_WINDOW: (f32, f32) = (640., 420.);

/// On macOS the view draws the title bar under the traffic lights. AppKit's
/// own is 32 pt high.
const TITLEBAR: f32 = 32.;
const TRAFFIC_LIGHTS: (f32, f32) = (9., 9.);

/// The system's blur behind frosted glass. Rune has `Blur` on Wayland and
/// `Acrylic` on Windows 11, and neither on macOS: see [`glass`].
const BACKDROP: WindowBackdrop = if cfg!(windows) {
    WindowBackdrop::Acrylic
} else {
    WindowBackdrop::Blur
};
/// The blur radius on macOS, in points: about that of AppKit's own materials.
const GLASS_BLUR: f32 = 30.;

/// How long quitting waits for agents, terminals and `ssh` to end.
const QUIT_WAIT: Duration = Duration::from_secs(10);
/// The same while the session ends, which blocks the UI thread.
const SESSION_END_WAIT: Duration = Duration::from_secs(1);

pub(crate) struct App {
    pub ws: Workspace,
    fonts_set: bool,
    /// The theme's terminal colours and glass as the last frame drew them,
    /// for `poll` to hand to every terminal: Rune has no appearance-change
    /// hook, so the view notices the change and wakes `poll`.
    terminal_theme: Cell<Option<(TerminalColors, bool)>>,
    /// The transparency and native appearance the window has.
    window: Option<(bool, Option<theme::Variant>)>,
}

impl App {
    fn load() -> Self {
        let dir = dev::config_directory().ok();
        if dev::uses_default_config() {
            match vela_core::config::migrate_legacy_directory() {
                Ok(true) => dev::log("migrated the vSCP configuration directory"),
                Ok(false) => {}
                Err(error) => dev::log(format_args!(
                    "couldn't migrate the vSCP configuration: {error}"
                )),
            }
        }
        let (appearance, settings, error) = Appearance::load(dir.as_deref());
        if let Some(error) = error {
            dev::log(error);
        }
        let client = std::env::current_exe()
            .and_then(vela_core::Client::new)
            .ok();
        let mut ws = Workspace::new(client, settings);
        ws.appearance = appearance;
        Self::from_workspace(ws)
    }

    #[cfg(test)]
    pub fn with_workspace(appearance: Appearance, mut ws: Workspace) -> Self {
        ws.appearance = appearance;
        Self::from_workspace(ws)
    }

    fn from_workspace(ws: Workspace) -> Self {
        Self {
            ws,
            fonts_set: false,
            terminal_theme: Cell::new(None),
            window: None,
        }
    }

    pub fn theme<T>(&self, cx: &Cx<T>) -> Theme {
        self.ws
            .appearance
            .current(cx.system_dark(), cx.system_reduced_transparency())
            .with_still(cx.is_reduced_motion())
            .with_titlebar(titlebar_height(cx))
    }
}

/// The height of the title bar the view draws: macOS only, and none in full
/// screen, where AppKit hides it.
fn titlebar_height<T>(cx: &Cx<T>) -> f32 {
    #[cfg(test)]
    if let Some(height) = dev::TEST_TITLEBAR.get() {
        return height;
    }
    if cfg!(all(target_os = "macos", not(test))) && !cx.is_full_screen() {
        TITLEBAR
    } else {
        0.
    }
}

/// The title and the band that moves the window, over everything else. The
/// sidebar and the details each paint their own part of the strip.
fn titlebar(height: f32, t: &Theme) -> El {
    row()
        .key("titlebar")
        .absolute(0., 0.)
        .w_full()
        .h(height)
        .px(80.)
        .center()
        .modal_exempt(true)
        .window_drag()
        .child(
            text("Vela")
                .font(theme::type_::BODY_MEDIUM)
                .color(t.secondary_text),
        )
}

/// Blurs what is behind the window on macOS, under everything Vela draws. It
/// has no tint or saturation of its own: the zones above bring the theme's
/// colours. The fill only shows until the window is transparent.
fn glass(t: &Theme) -> Option<El> {
    (cfg!(target_os = "macos") && t.glassy).then(|| {
        let blur = MaterialParams::new().blur(GLASS_BLUR);
        let layer = el()
            .key("glass")
            .absolute(0., 0.)
            .w_full()
            .h_full()
            .fill(t.background)
            .system_material_with(SystemMaterial::Backdrop, blur)
            .inert();
        components::motion::plain(layer, true)
    })
}

fn view(s: &App, cx: &mut Cx<App>) -> El {
    let titlebar_height = titlebar_height(cx);
    let (width, height) = cx.window_size();
    if let Some(reduce) = dev::reduce_motion() {
        cx.reduced_motion(reduce);
    }
    let t = s.theme(cx);
    s.ws.environment.set(workspace::Environment {
        dark: cx.system_dark(),
        reduced_transparency: cx.system_reduced_transparency(),
        reduced_motion: cx.is_reduced_motion(),
        width,
        height: height - titlebar_height,
        titlebar: titlebar_height,
    });
    // Return presses the focused control, as Space does.
    cx.press_on_return();
    components::tooltip::install(cx, &t);
    cx.foreground(t.text);
    let drawn = Some((t.terminal, t.glassy));
    if s.terminal_theme.get() != drawn {
        s.terminal_theme.set(drawn);
        s.ws.inbox.push(workspace::Event::Tick);
    }
    let ws = &s.ws;
    let titlebar = (titlebar_height > 0.).then(|| titlebar(titlebar_height, &t));
    if ws.quitting {
        return el()
            .key("quitting")
            .w_full()
            .h_full()
            .fill(t.chrome(t.background))
            .children(glass(&t))
            .child(
                text("Closing connections…")
                    .font(theme::type_::BODY)
                    .color(t.text)
                    .absolute(16., 16. + titlebar_height),
            )
            .children(titlebar);
    }
    let mut details = details::view(ws, &t, cx);
    if titlebar_height > 0. {
        details = col()
            .key("main-column")
            .grow(1.)
            .shrink()
            .min_w(0.)
            .h_full()
            .child(
                el().w_full()
                    .h(titlebar_height)
                    .fill(details::background(ws, &t)),
            )
            .child(details.w_full().min_h(0.));
    }
    let mut root = el()
        .key("root")
        .w_full()
        .h_full()
        .children(glass(&t))
        .child(
            row()
                .key("workspace")
                .w_full()
                .h_full()
                .child(sidebar::view(ws, &t))
                .child(details),
        );
    // Each zone paints its own backdrop in glass mode.
    if !t.glassy {
        root = root.fill(t.background);
    }
    let mut layers = Vec::new();
    if ws.security_hover
        && let Some(server) = ws.selected_server()
        && let Some(Connection::Connected { security, .. }) = ws.connections.get(&server.id)
    {
        layers.push(security::card(security, &t));
    }
    if let Some(server) = ws.selected_server()
        && let Some(Connection::Connected { files, view, .. }) = ws.connections.get(&server.id)
    {
        if view.shows_files() {
            layers.extend(files::view::menus(
                files,
                &ws.pickers(&server.id),
                ws.terminals_shared.external.selected(),
                &t,
            ));
        }
        if let Some(dialog) = &files.transfers.permissions {
            layers.push(files::permissions::view(dialog, &server.id, &t));
        }
    }
    // A question that comes up while Go to is open waits for it to close.
    if ws.palette.is_none() {
        layers.extend(files::transfers::dialog(ws, &t));
    }
    layers.extend(settings::view(ws, &t));
    layers.extend(palette::view(ws, &t));
    // Above Settings, so requests can be answered there too.
    layers.extend(mcp::live::view(ws, &t, cx));
    layers.extend(dialogs::view(ws, &t));
    layers.extend(mcp::view(ws, &t));
    if let Some(menu) = &ws.row_menu
        && let Some(server) = ws.servers.iter().find(|server| server.id == menu.id)
    {
        layers.push(sidebar::row_menu(
            menu,
            server,
            ws.connections.get(&menu.id),
            &t,
        ));
    }
    layers.extend(mcp::menu(ws, &t));
    layers.extend(mcp::tip(ws, &t));
    root = if titlebar_height > 0. {
        // Overlays cover the workspace. Only what dims the window reaches the
        // title bar (`modal::over_titlebar`), which still drags the window.
        root.child(
            el().key("overlays")
                .absolute(0., titlebar_height)
                .w_full()
                .h(height - titlebar_height)
                .children(layers),
        )
    } else {
        root.children(layers)
    };
    root.children(titlebar)
}

fn setup(s: &mut App, waker: Waker) {
    s.ws.inbox.set_waker(waker);
    files::finder::initialize();
    s.ws.start();
}

fn poll(s: &mut App, _: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    if !s.fonts_set {
        // The monospace family comes from fontconfig on Linux, so it is set
        // at runtime instead of in `AppSpec::families`.
        s.fonts_set = true;
        tx.set_font_families(fonts::UI, fonts::mono_list(theme::monospace()));
        changed = true;
    }
    if let Some((colors, glassy)) = s.terminal_theme.get() {
        s.ws.set_terminal_theme(colors, glassy);
    }
    let changed = changed | s.ws.poll(tx);
    sync_window(s, tx);
    #[cfg(all(target_os = "macos", not(test)))]
    if s.window.is_some_and(|(transparent, _)| transparent) {
        macos::keep_shadow_outside();
    }
    changed
}

/// Keeps the native window in step with the appearance: transparency and blur
/// for frosted glass, and the light or dark chrome of a forced scheme.
fn sync_window(s: &mut App, tx: &mut Tx) {
    let reduced = s.ws.environment.get().reduced_transparency;
    let wanted = (
        s.ws.appearance.transparent(reduced),
        s.ws.appearance.native(),
    );
    if s.window == Some(wanted) {
        return;
    }
    let before = s.window.replace(wanted);
    if before.is_some_and(|(transparent, _)| transparent != wanted.0) {
        tx.set_window_transparent(wanted.0);
        tx.set_window_backdrop(if wanted.0 {
            BACKDROP
        } else {
            WindowBackdrop::None
        });
    }
    if before.map(|(_, native)| native) != Some(wanted.1) {
        tx.set_color_scheme(match wanted.1 {
            None => rune::ColorScheme::System,
            Some(theme::Variant::Light) => rune::ColorScheme::Light,
            Some(theme::Variant::Dark) => rune::ColorScheme::Dark,
        });
    }
}

/// Marked text and commits from the input method, for the focused terminal or
/// file list.
fn on_ime(s: &mut App, ime: &Ime, tx: &mut Tx) -> bool {
    let Some(pane) = s.ws.focused_terminal_mut() else {
        return s.ws.filter_ime(ime, tx);
    };
    match ime {
        Ime::Preedit(text, ..) => pane.preedit(text),
        Ime::Commit(text) => pane.commit(text),
        Ime::Disabled => pane.preedit(""),
        Ime::Select(_) | Ime::Enabled => return false,
    }
    true
}

/// Hears every key before what has the focus. Ctrl+Q quits from anywhere, as
/// ⌘Q does through the app menu on macOS. There, Rune's Window menu closes the
/// window on ⌘W, which would quit Vela: only a terminal tab closes with it.
fn capture_key(s: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    trace_key(s, event);
    let plain = !event.mods.shift && !event.mods.alt;
    match event.key {
        Key::Command('q') if plain && !cfg!(target_os = "macos") => tx.quit(),
        Key::Command('w') if plain && cfg!(target_os = "macos") => {
            return s.ws.focused_terminal_mut().is_none();
        }
        _ => return s.ws.quitting,
    }
    true
}

/// `VELA_DEV_LOG=1`: each key with what it resolves to and the key
/// contexts, as `[keys]` lines.
fn trace_key(s: &mut App, event: &KeyEvent) {
    if !cfg!(feature = "dev") || !dev::logging() {
        return;
    }
    let terminal = s.ws.focused_terminal_mut().is_some();
    let action = if event.key == Key::Command('q') {
        "vela::Quit"
    } else if terminal && let Some(shortcut) = terminal::input::shortcut(event) {
        shortcut.action()
    } else if terminal && !terminal::input::workspace_chord(event) {
        "none"
    } else {
        match &event.key {
            Key::Command('1') => "workspace::ShowFiles",
            Key::Command('2') => "workspace::ShowTerminal",
            Key::Command('3') => "workspace::ShowBoth",
            Key::Function(6) => "workspace::SwitchFocus",
            Key::Command('s') => "workspace::ToggleSidebar",
            Key::Command(',') => "workspace::OpenSettings",
            Key::Command('k') => "workspace::GoTo",
            _ => "none",
        }
    };
    let contexts = if terminal {
        "[Workspace, Terminal]"
    } else {
        "[Workspace]"
    };
    eprintln!(
        "[keys] {:?} {:?} action={action} contexts={contexts}",
        event.key, event.mods
    );
}

/// Every way to quit goes through here once: the window closing, Ctrl+Q or
/// ⌘Q, and the restart after an update.
fn on_quit(s: &mut App, _: &mut Tx) {
    s.ws.begin_quit();
    // No cleanup phase follows when the session ends.
    if rune::session_ending()
        && let Some(shutdown) = s.ws.take_shutdown()
    {
        let (done, ended) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            shutdown.wait();
            let _ = done.send(());
        });
        let _ = ended.recv_timeout(SESSION_END_WAIT);
    }
}

fn on_quit_cleanup(s: &mut App, cleanup: QuitCleanup, _: &mut Tx) {
    if let Some(shutdown) = s.ws.take_shutdown() {
        std::thread::spawn(move || {
            shutdown.wait();
            cleanup.finish();
        });
    }
}

/// Workspace shortcuts: Cmd/Ctrl+1, +2 and +3 switch views, F6 goes between the
/// files and the terminal, Cmd+T or Ctrl+Shift+T opens a terminal, +S toggles the sidebar,
/// +, opens Settings, +K opens Go to and Escape ends a drag or closes the row menu.
fn on_key(s: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    if s.ws.dialog.is_some() || s.ws.mcp.is_open() {
        return false;
    }
    if s.ws.palette.is_some() && event.key != Key::Command('k') {
        return false;
    }
    match &event.key {
        Key::Command('k') if !event.mods.alt => s.ws.toggle_palette(tx),
        Key::Command('1') => s.ws.switch_session_view(SessionView::Files, tx),
        Key::Command('2') => s.ws.switch_session_view(SessionView::Terminal, tx),
        Key::Command('3') => s.ws.switch_session_view(SessionView::Both, tx),
        Key::Command('t')
            if terminal::input::shortcut(event) == Some(terminal::input::Shortcut::NewTab) =>
        {
            s.ws.new_terminal(tx)
        }
        Key::Function(6) => return s.ws.switch_focus(tx),
        Key::Command('s') => s.ws.toggle_sidebar(),
        Key::Command(',') => s.ws.open_settings(tx),
        Key::Escape => return s.ws.escape(tx),
        _ => return false,
    }
    true
}

fn spec() -> AppSpec<App> {
    let titlebar = if cfg!(all(target_os = "macos", not(test))) {
        TITLEBAR
    } else {
        0.
    };
    AppSpec {
        min_size: Some((MIN_WINDOW.0, MIN_WINDOW.1 + titlebar)),
        families: (fonts::UI, fonts::MONO_FALLBACK),
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        ..AppSpec::without_init(
            "Vela",
            (dev::window_width().unwrap_or(WINDOW.0), WINDOW.1 + titlebar),
            view,
        )
    }
}

/// The app with its keyboard and quit hooks, as the tests run it too.
fn app(state: App) -> rune::App<App> {
    fonts::register_embedded();
    rune::App::new(spec())
        .with_state(state)
        .on_ime(on_ime)
        .on_key_capture(capture_key)
        .on_quit(on_quit)
        .on_quit_cleanup(QUIT_WAIT, on_quit_cleanup)
        .keep_visible_during_quit_cleanup(true)
}

pub fn run() {
    let started = Instant::now();
    let fonts = std::thread::spawn(fonts::register_monospace);
    let state = App::load();
    let transparent = state.ws.appearance.transparent(false);
    terminal::install_hooks();
    let mut window = app(state)
        .on_clipboard_change(|s: &mut App, tx: &mut Tx| s.ws.clipboard_changed(tx))
        .on_focus(|s: &mut App, focused, _: &mut Tx| {
            s.ws.window_active = focused;
            if files::native_drag::NATIVE_DRAG && !focused {
                s.ws.files_blurred();
            }
        })
        .app_id("vela")
        .transparent(transparent);
    if dev::trace_startup() {
        let mut traced = false;
        // `on_frame_presented` misses the frames that Rune paints on the CPU
        // until the GPU is ready, so it would report the handover instead.
        window = window.on_frame_encoded(move |frame| {
            if !traced && frame.outcome() == FrameOutcome::Drawn {
                traced = true;
                eprintln!(
                    "Vela startup: {:.2} ms",
                    started.elapsed().as_secs_f64() * 1000.0
                );
            }
        });
    }
    if cfg!(target_os = "linux") {
        window = window.wheel_line(WHEEL_NOTCH);
    }
    if cfg!(target_os = "macos") {
        window = window
            .titlebar(Titlebar::new(TITLEBAR).traffic_lights(TRAFFIC_LIGHTS.0, TRAFFIC_LIGHTS.1));
    }
    if dev::floating_window() {
        window = window.float_on_open();
    }
    if transparent {
        window = window.window_backdrop(BACKDROP);
    }
    let _ = fonts.join();
    window.run();
}

#[cfg(test)]
mod first_run_tests;
#[cfg(test)]
mod font_tests;
#[cfg(all(test, unix))]
mod header_tests;
#[cfg(all(test, unix))]
mod key_tests;
#[cfg(all(test, unix))]
mod page_tests;
#[cfg(all(test, unix))]
mod palette_tests;
#[cfg(test)]
mod sidebar_tests;
#[cfg(all(test, unix))]
pub(crate) mod test_support;
#[cfg(test)]
mod tests;
