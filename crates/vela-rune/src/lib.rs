//! Vela's desktop UI on Rune. During the migration (docs/RUNE_MIGRATION.md)
//! this crate grows screen by screen beside the GPUI app in crates/vela-app,
//! with the same look, behaviour and `VELA_DEV_*` hooks.

pub mod components;
pub mod dev;
pub mod icons;
pub mod keys;
pub mod theme;

use std::time::Instant;

use rune::{AppSpec, Cx, El, Tx, WindowBackdrop, col};

use crate::theme::{Appearance, Theme, UI_FAMILY};

/// The window's default size and GPUI's minimum.
pub const WINDOW: (f32, f32) = (1100., 700.);
pub const MIN_WINDOW: (f32, f32) = (640., 420.);

pub struct App {
    pub appearance: Appearance,
    fonts_set: bool,
}

impl App {
    pub fn load() -> Self {
        let dir = dev::config_directory().ok();
        let (appearance, _, error) = Appearance::load(dir.as_deref());
        if let Some(error) = error {
            dev::log(error);
        }
        Self::with_appearance(appearance)
    }

    pub fn with_appearance(appearance: Appearance) -> Self {
        Self {
            appearance,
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
    col().key("root").w_full().h_full().fill(if t.glassy {
        t.content(t.background)
    } else {
        t.background
    })
}

fn poll(s: &mut App, _: f64, tx: &mut Tx) -> bool {
    if !s.fonts_set {
        // The monospace family comes from fontconfig on Linux, so it is set
        // at runtime instead of in `AppSpec::families`.
        s.fonts_set = true;
        tx.set_font_families(UI_FAMILY, theme::monospace());
        return true;
    }
    false
}

pub fn spec() -> AppSpec<App> {
    AppSpec {
        min_size: Some(MIN_WINDOW),
        families: (UI_FAMILY, "ui-monospace"),
        poll: Some(poll),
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
