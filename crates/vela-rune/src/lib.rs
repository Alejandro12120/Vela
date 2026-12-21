//! Vela's desktop UI on Rune. During the migration (docs/RUNE_MIGRATION.md)
//! this crate grows screen by screen beside the GPUI app in crates/vela-app,
//! with the same look, behaviour and `VELA_DEV_*` hooks.

pub mod components;
pub mod details;
pub mod dev;
pub mod dialogs;
pub mod form;
pub mod icons;
pub mod keys;
pub mod security;
pub mod server_icons;
pub mod sidebar;
pub mod theme;
pub mod worker;
pub mod workspace;

use std::time::Instant;

use rune::{AppSpec, Cx, El, Key, KeyEvent, Tx, Waker, WindowBackdrop, el, row};

use crate::{
    components::session_switch::SessionView,
    theme::{Appearance, Theme, UI_FAMILY},
    workspace::{Connection, Workspace},
};

/// The window's default size and GPUI's minimum.
pub const WINDOW: (f32, f32) = (1100., 700.);
pub const MIN_WINDOW: (f32, f32) = (640., 420.);

pub struct App {
    pub appearance: Appearance,
    pub ws: Workspace,
    fonts_set: bool,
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
        Self {
            appearance,
            ws: Workspace::new(client, settings),
            fonts_set: false,
        }
    }

    pub fn with_appearance(appearance: Appearance) -> Self {
        Self::with_workspace(appearance, Workspace::new(None, Default::default()))
    }

    pub fn with_workspace(appearance: Appearance, ws: Workspace) -> Self {
        Self {
            appearance,
            ws,
            fonts_set: false,
        }
    }

    pub fn theme<T>(&self, cx: &Cx<T>) -> Theme {
        self.appearance
            .current(cx.system_dark(), cx.system_reduced_transparency())
    }
}

pub fn view(s: &App, cx: &mut Cx<App>) -> El {
    let t = s.theme(cx);
    if let Some(reduce) = dev::reduce_motion() {
        cx.reduced_motion(reduce);
    }
    components::tooltip::install(cx, &t);
    cx.foreground(t.text);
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
    root = root.children(dialogs::view(ws, &t));
    if let Some(menu) = &ws.row_menu
        && let Some(server) = ws.servers.iter().find(|server| server.id == menu.id)
    {
        root = root.child(sidebar::row_menu(
            menu,
            server,
            ws.connections.get(&menu.id),
            &t,
        ));
    }
    root
}

fn setup(s: &mut App, waker: Waker) {
    s.ws.inbox.set_waker(waker);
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
    changed | s.ws.poll(tx)
}

/// Workspace shortcuts, as GPUI's `Workspace` key context: Cmd/Ctrl+1 and
/// +2 switch views, +S toggles the sidebar, +, opens Settings and Escape
/// ends a drag or closes the row menu.
fn on_key(s: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    if s.ws.dialog.is_some() {
        return false;
    }
    match &event.key {
        Key::Command('1') => s.ws.switch_view(SessionView::Files),
        Key::Command('2') => s.ws.switch_view(SessionView::Terminal),
        Key::Command('s') => s.ws.toggle_sidebar(),
        Key::Command(',') => s.ws.open_settings(),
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
    let app = App::load();
    let transparent = app.appearance.transparent(false);
    let mut traced = false;
    let mut window = rune::App::new(spec())
        .with_state(app)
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
    if transparent {
        window = window.window_backdrop(WindowBackdrop::Blur);
    }
    window.run();
}

#[cfg(test)]
mod tests;
