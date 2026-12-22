//! Vela's desktop UI on Rune. During the migration (docs/RUNE_MIGRATION.md)
//! this crate grows screen by screen beside the GPUI app in crates/vela-app,
//! with the same look, behaviour and `VELA_DEV_*` hooks.

pub mod components;
pub mod details;
pub mod dev;
pub mod dialogs;
pub mod external_terminal;
pub mod files;
pub mod fonts;
pub mod form;
pub mod heap;
pub mod icons;
pub mod keys;
pub mod mcp;
pub mod security;
pub mod server_icons;
pub mod settings;
pub mod sidebar;
pub mod terminal;
pub mod theme;
pub mod worker;
pub mod workspace;

use std::{cell::Cell, time::Instant};

use rune::{AppSpec, Cx, El, Ime, Key, KeyEvent, Tx, Waker, WindowBackdrop, el, row};
use vela_core::appearance::TerminalColors;

use crate::{
    components::session_switch::SessionView,
    theme::{Appearance, Theme, UI_FAMILY},
    workspace::{Connection, Workspace},
};

/// GPUI scrolls three lines of the window's 18 pt line height for each
/// mouse-wheel notch on Linux (`SCROLL_LINES` × `line_height`); Rune's
/// default there is 120 pt.
pub const WHEEL_LINES: f32 = 3.;
pub const WHEEL_NOTCH: f32 = WHEEL_LINES * theme::type_::LINE;

/// The window's default size and GPUI's minimum.
pub const WINDOW: (f32, f32) = (1100., 700.);
pub const MIN_WINDOW: (f32, f32) = (640., 420.);

pub struct App {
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
    pub fn load() -> Self {
        let dir = dev::config_directory().ok();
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

    pub fn with_appearance(appearance: Appearance) -> Self {
        Self::with_workspace(appearance, Workspace::new(None, Default::default()))
    }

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
    }
}

pub fn view(s: &App, cx: &mut Cx<App>) -> El {
    let t = s.theme(cx);
    let (width, height) = cx.window_size();
    s.ws.environment.set(workspace::Environment {
        dark: cx.system_dark(),
        reduced_transparency: cx.system_reduced_transparency(),
        width,
        height,
    });
    if let Some(reduce) = dev::reduce_motion() {
        cx.reduced_motion(reduce);
    }
    // Return presses the focused control, as Space does and as in GPUI.
    cx.press_on_return();
    components::tooltip::install(cx, &t);
    cx.foreground(t.text);
    let drawn = Some((t.terminal, t.glassy));
    if s.terminal_theme.get() != drawn {
        s.terminal_theme.set(drawn);
        s.ws.inbox.push(workspace::Event::Tick);
    }
    let ws = &s.ws;
    let mut root = el().key("root").w_full().h_full().child(
        row()
            .key("workspace")
            .w_full()
            .h_full()
            .child(sidebar::view(ws, &t))
            .child(details::view(ws, &t, cx)),
    );
    // Each zone paints its own backdrop in glass mode.
    if !t.glassy {
        root = root.fill(t.background);
    }
    if ws.security_hover
        && let Some(server) = ws.selected_server()
        && let Some(Connection::Connected { security, .. }) = ws.connections.get(&server.id)
    {
        root = root.child(security::card(security, &t));
    }
    root = root.children(details::edits_popover(ws, &t));
    if let Some(server) = ws.selected_server()
        && let Some(files) = ws.files(&server.id)
    {
        root = root.children(files::transfers::dialog(&files.transfers, &server.id, &t));
        if let Some(dialog) = &files.transfers.permissions {
            root = root.child(files::permissions::view(dialog, &server.id, &t));
        }
    }
    root = root
        .children(settings::view(ws, &t))
        // Above Settings, so requests can be answered there too.
        .children(mcp::live::view(ws, &t, cx))
        .children(dialogs::view(ws, &t))
        .children(mcp::view(ws, &t));
    if let Some(menu) = &ws.row_menu
        && let Some(server) = ws.servers.iter().find(|server| server.id == menu.id)
    {
        root = root.child(sidebar::row_menu(
            menu,
            server,
            ws.connections.get(&menu.id),
            ws.mcp_header_status(&menu.id).is_visible(),
            &t,
        ));
    }
    root.children(mcp::menu(ws, &t)).children(mcp::tip(ws, &t))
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
        tx.set_font_families(UI_FAMILY, theme::monospace());
        changed = true;
    }
    if let Some((colors, glassy)) = s.terminal_theme.get() {
        s.ws.set_terminal_theme(colors, glassy);
    }
    let changed = changed | s.ws.poll(tx);
    sync_window(s, tx);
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
            WindowBackdrop::Blur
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

/// Marked text and commits from the input method, for the focused terminal.
fn on_ime(s: &mut App, ime: &Ime, _: &mut Tx) -> bool {
    let Some(pane) = s.ws.focused_terminal_mut() else {
        return false;
    };
    match ime {
        Ime::Preedit(text, ..) => pane.preedit(text),
        Ime::Commit(text) => pane.commit(text),
        Ime::Disabled => pane.preedit(""),
        Ime::Select(_) | Ime::Enabled => return false,
    }
    true
}

/// `VELA_DEV_LOG=1`: each key with what it resolves to and the key
/// contexts, as GPUI's `[keys]` lines. Only logs; the key goes on.
fn trace_key(s: &mut App, event: &KeyEvent, _: &mut Tx) -> bool {
    if !cfg!(feature = "dev") || !dev::logging() {
        return false;
    }
    let terminal = s.ws.focused_terminal_mut().is_some();
    let action = if terminal && let Some(shortcut) = terminal::input::shortcut(event) {
        shortcut.action()
    } else if terminal && !terminal::input::workspace_chord(event) {
        "none"
    } else {
        match &event.key {
            Key::Command('1') => "workspace::ShowFiles",
            Key::Command('2') => "workspace::ShowTerminal",
            Key::Command('s') => "workspace::ToggleSidebar",
            Key::Command(',') => "workspace::OpenSettings",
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
    false
}

/// Workspace shortcuts, as GPUI's `Workspace` key context: Cmd/Ctrl+1 and
/// +2 switch views, +S toggles the sidebar, +, opens Settings and Escape
/// ends a drag or closes the row menu.
fn on_key(s: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    if s.ws.dialog.is_some() || s.ws.mcp.is_open() {
        return false;
    }
    match &event.key {
        Key::Command('1') => s.ws.switch_session_view(SessionView::Files, tx),
        Key::Command('2') => s.ws.switch_session_view(SessionView::Terminal, tx),
        Key::Command('s') => s.ws.toggle_sidebar(),
        Key::Command(',') => s.ws.open_settings(tx),
        Key::Escape => return s.ws.escape(tx),
        _ => return false,
    }
    true
}

pub fn spec() -> AppSpec<App> {
    AppSpec {
        min_size: Some(MIN_WINDOW),
        families: (UI_FAMILY, "ui-monospace"),
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        ..AppSpec::without_init(
            "Vela",
            (dev::window_width().unwrap_or(WINDOW.0), WINDOW.1),
            view,
        )
    }
}

pub fn run() {
    let started = Instant::now();
    let trace = dev::trace_startup();
    let fonts = std::thread::spawn(fonts::register_ui);
    let app = App::load();
    let transparent = app.ws.appearance.transparent(false);
    let mut traced = false;
    terminal::install_hooks();
    let mut window = rune::App::new(spec())
        .with_state(app)
        .on_ime(on_ime)
        .on_key_capture(trace_key)
        .on_close(|s: &mut App, _: &mut Tx| {
            s.ws.stop_mcp();
            s.ws.files_quit();
        })
        .on_clipboard_change(|s: &mut App, tx: &mut Tx| s.ws.clipboard_changed(tx))
        .on_focus(|s: &mut App, focused, _: &mut Tx| {
            s.ws.window_active = focused;
            if files::native_drag::NATIVE_DRAG && !focused {
                s.ws.files_blurred();
            }
        })
        .app_id("vela")
        .transparent(transparent)
        .on_frame_presented(move |_| {
            if trace && !traced {
                traced = true;
                eprintln!(
                    "Vela startup: {:.2} ms",
                    started.elapsed().as_secs_f64() * 1000.0
                );
            }
        });
    if cfg!(target_os = "linux") {
        window = window.wheel_line(WHEEL_NOTCH);
    }
    if transparent {
        window = window.window_backdrop(WindowBackdrop::Blur);
    }
    let _ = fonts.join();
    window.run();
}

#[cfg(all(test, unix))]
pub(crate) mod test_support;
#[cfg(test)]
mod tests;
