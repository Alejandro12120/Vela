//! Vela on Rune: a go/no-go spike, not a port. One window with Vela's sidebar
//! and content layout, a local Files pane and the integrated terminal.

pub mod dev;
pub mod files;
pub mod remote;
pub mod terminal;
pub mod theme;

#[path = "../../../crates/vela-app/src/file_metadata.rs"]
#[allow(dead_code)]
pub(crate) mod file_metadata;

use std::{path::PathBuf, time::Instant};

use rune::{
    AppSpec, Color, Cx, El, Key, KeyEvent, SystemMaterial, Tx, Waker, WindowBackdrop, col, el,
    icon, row, text,
};
use vela_core::{appearance::Glass, settings::Settings};

use crate::{
    terminal::{TermPane, imported},
    theme::{Theme, Themes},
};

/// The type scale from the Heyrico skill: 13 px body, 12 px metadata.
pub mod type_ {
    use rune::TextStyle;
    pub const BODY: TextStyle = TextStyle::new(13.0, 400.0).tracking(-0.15);
    pub const BODY_MEDIUM: TextStyle = TextStyle::new(13.0, 500.0).tracking(-0.15);
    pub const META: TextStyle = TextStyle::new(12.0, 400.0);
    pub const SECTION: TextStyle = TextStyle::new(12.0, 500.0);
}

/// Vela's Lucide icons (`crates/vela-app/assets/icons`, ISC), as Rune icons.
pub mod icons {
    use rune::Icon;
    macro_rules! lucide {
        ($id:ident, $name:literal, $($path:literal),+) => {
            pub static $id: Icon = Icon {
                name: $name,
                view: 24.0,
                body: concat!($("<path ", r#"fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round""#, " d=\"", $path, "\"/>"),+),
            };
        };
    }
    lucide!(
        FOLDER,
        "vela-folder",
        "M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z"
    );
    lucide!(
        FOLDER_OPEN,
        "vela-folder-open",
        "m6 14 1.5-2.9A2 2 0 0 1 9.24 10H20a2 2 0 0 1 1.94 2.5l-1.54 6a2 2 0 0 1-1.95 1.5H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H18a2 2 0 0 1 2 2v2"
    );
    lucide!(
        FILE,
        "vela-file",
        "M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2z",
        "M14 2v5a1 1 0 0 0 1 1h5"
    );
    lucide!(
        MONITOR,
        "vela-monitor",
        "M2 5a2 2 0 0 1 2-2h16a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2z",
        "M8 21h8",
        "M12 17v4"
    );
    lucide!(
        SERVER,
        "vela-server",
        "M4 2h16a2 2 0 0 1 2 2v4a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2z",
        "M4 14h16a2 2 0 0 1 2 2v4a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2v-4a2 2 0 0 1 2-2z",
        "M6 6h.01",
        "M6 18h.01"
    );
    lucide!(
        TERMINAL,
        "vela-terminal",
        "m7 11 2-2-2-2",
        "M11 13h4",
        "M5 3h14a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z"
    );
    lucide!(
        SETTINGS,
        "vela-settings",
        "M9.671 4.136a2.34 2.34 0 0 1 4.659 0 2.34 2.34 0 0 0 3.319 1.915 2.34 2.34 0 0 1 2.33 4.033 2.34 2.34 0 0 0 0 3.831 2.34 2.34 0 0 1-2.33 4.033 2.34 2.34 0 0 0-3.319 1.915 2.34 2.34 0 0 1-4.659 0 2.34 2.34 0 0 0-3.32-1.915 2.34 2.34 0 0 1-2.33-4.033 2.34 2.34 0 0 0 0-3.831A2.34 2.34 0 0 1 6.35 6.051a2.34 2.34 0 0 0 3.319-1.915",
        "M15 12a3 3 0 1 1-6 0 3 3 0 0 1 6 0"
    );
}

pub const SIDEBAR_W: f32 = 232.0;
const HEADER_H: f32 = 48.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Files,
    Terminal,
}

pub struct App {
    pub view: View,
    pub files: files::FilesPane,
    pub remote: Option<remote::Remote>,
    config: Option<PathBuf>,
    pub terminal: TermPane,
    pub themes: Themes,
    pub glass: Glass,
    pub force_dark: Option<bool>,
    pub reduce_motion: Option<bool>,
    pub reduce_transparency: Option<bool>,
    waker: Option<Waker>,
    bridged: bool,
    focused_once: bool,
}

fn terminal_pane(s: &mut App) -> &mut TermPane {
    &mut s.terminal
}

impl App {
    pub fn load() -> Self {
        let config = dev::config_directory().ok();
        let settings = config
            .as_deref()
            .and_then(|dir| Settings::load(dir).ok())
            .unwrap_or_default();
        let themes = config
            .as_deref()
            .map_or_else(Themes::default, |dir| Themes::load(dir, &settings));
        let root = dev::local_root()
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("/"));
        let external = settings.external_terminal.as_deref().and_then(|id| {
            use vela_core::settings::TerminalConfigSource::*;
            match id {
                "kitty" => Some(Kitty),
                "ghostty" => Some(Ghostty),
                "alacritty" => Some(Alacritty),
                "foot" => Some(Foot),
                "wezterm" => Some(Wezterm),
                _ => Option::None,
            }
        });
        let imported = imported::load(settings.terminal_config, external);
        let force_dark = dev::theme();
        let theme = themes.pick(force_dark.unwrap_or(false));
        let terminal = TermPane::new(
            imported,
            settings.terminal_colors,
            theme.terminal,
            dev::terminal_font_size().or(settings.terminal_font_size),
            settings.terminal_copy_on_select,
        );
        let mut glass = settings.appearance.glass;
        if let Ok(value) = std::env::var("VELA_DEV_GLASS")
            && let Some((chrome, content)) = value.split_once(',')
            && let (Ok(chrome), Ok(content)) = (chrome.parse::<u8>(), content.parse::<u8>())
        {
            glass = Glass {
                enabled: true,
                chrome: chrome.clamp(30, 100),
                content: content.clamp(30, 100),
            };
        }
        Self {
            view: if dev::start_in_terminal() {
                View::Terminal
            } else {
                View::Files
            },
            files: files::FilesPane::open(&root),
            remote: config.as_deref().and_then(remote::Remote::from_dev),
            config,
            terminal,
            themes,
            glass,
            force_dark,
            reduce_motion: dev::flag("VELA_DEV_REDUCE_MOTION"),
            reduce_transparency: dev::flag("VELA_DEV_REDUCE_TRANSPARENCY"),
            waker: None,
            bridged: false,
            focused_once: false,
        }
    }

    pub fn theme(&self, cx: &Cx<App>) -> Theme {
        self.themes
            .pick(self.force_dark.unwrap_or_else(|| cx.system_dark()))
    }

    fn glassy(&self, cx: &Cx<App>) -> bool {
        self.glass.enabled
            && !self
                .reduce_transparency
                .unwrap_or_else(|| cx.system_reduced_transparency())
    }
}

fn nav_item(label: &str, glyph: &'static rune::Icon, selected: bool, t: &Theme) -> El {
    let item = row()
        .h(32.0)
        .px(8.0)
        .gap(8.0)
        .items_center()
        .radius(8.0)
        .role("button")
        .label(label)
        .child(icon(glyph, 16.0).color(if selected { t.text } else { t.secondary_text }))
        .child(
            text(label)
                .font(if selected {
                    type_::BODY_MEDIUM
                } else {
                    type_::BODY
                })
                .color(t.text)
                .truncate(),
        );
    if selected {
        item.fill(t.selection)
    } else {
        item.hover(t.hover)
    }
}

fn remote_card(remote: &remote::Remote, t: &Theme) -> El {
    let status = match &remote.status {
        remote::Status::Connecting => "Connecting…".to_owned(),
        remote::Status::Ready => "Connected".to_owned(),
        remote::Status::Failed(_) => "Couldn't connect".to_owned(),
    };
    col()
        .key("server-remote")
        .gap(2.0)
        .padding(8.0)
        .radius(8.0)
        .role("button")
        .label(remote.name.as_str())
        .child(
            row()
                .gap(8.0)
                .items_center()
                .child(icon(&icons::SERVER, 16.0).color(t.text))
                .child(
                    text(remote.name.as_str())
                        .font(type_::BODY_MEDIUM)
                        .color(t.text)
                        .truncate(),
                ),
        )
        .child(
            text(status)
                .font(type_::META)
                .color(t.secondary_text)
                .pl(24.0)
                .truncate(),
        )
}

fn sidebar(s: &App, t: &Theme, glassy: bool) -> El {
    let fill = if glassy {
        t.sidebar.alpha(f32::from(s.glass.chrome) / 100.0)
    } else {
        t.sidebar
    };
    let server = col()
        .key("server-local")
        .gap(2.0)
        .padding(8.0)
        .radius(8.0)
        .fill(t.selection)
        .role("button")
        .label("This Computer")
        .child(
            row()
                .gap(8.0)
                .items_center()
                .child(icon(&icons::MONITOR, 16.0).color(t.text))
                .child(
                    text("This Computer")
                        .font(type_::BODY_MEDIUM)
                        .color(t.text)
                        .truncate(),
                ),
        )
        .child(
            text(std::env::var("USER").unwrap_or_default() + "@localhost")
                .font(type_::META)
                .color(t.secondary_text)
                .pl(24.0)
                .truncate(),
        );
    col()
        .key("sidebar")
        .w(SIDEBAR_W)
        .h_full()
        .padding(8.0)
        .gap(4.0)
        .fill(fill)
        .system_material(SystemMaterial::Sidebar)
        .border_sides([0.0, 1.0, 0.0, 0.0], t.border)
        .child(
            row()
                .h(36.0)
                .px(8.0)
                .items_center()
                .child(text("Vela").font(type_::BODY_MEDIUM).color(t.text)),
        )
        .child(
            text("SERVERS")
                .font(type_::SECTION)
                .color(t.secondary_text)
                .px(8.0)
                .pt(8.0)
                .pb(4.0),
        )
        .child(server)
        .children(s.remote.as_ref().map(|remote| remote_card(remote, t)))
        .child(el().grow(1.0))
        .child(nav_item("Settings", &icons::SETTINGS, false, t))
}

fn segment(label: &'static str, view: View, current: View, t: &Theme) -> El {
    let on = view == current;
    let item = row()
        .key(if view == View::Files {
            "tab-files"
        } else {
            "tab-terminal"
        })
        .h(26.0)
        .px(10.0)
        .gap(6.0)
        .items_center()
        .radius(6.0)
        .role("tab")
        .label(label)
        .checked(on)
        .child(
            icon(
                if view == View::Files {
                    &icons::FOLDER
                } else {
                    &icons::TERMINAL
                },
                14.0,
            )
            .color(if on { t.text } else { t.secondary_text }),
        )
        .child(
            text(label)
                .font(if on { type_::BODY_MEDIUM } else { type_::BODY })
                .color(if on { t.text } else { t.secondary_text }),
        )
        .on_press(move |s: &mut App, tx: &mut Tx| switch(s, view, tx));
    if on {
        item.fill(t.raised).border(1.0, t.border)
    } else {
        item.hover(t.hover)
    }
}

fn switch(s: &mut App, view: View, tx: &mut Tx) {
    s.view = view;
    tx.focus(
        if view == View::Terminal {
            "terminal"
        } else {
            files::LIST_KEY
        },
        false,
    );
}

fn header(s: &App, t: &Theme) -> El {
    row()
        .key("header")
        .h(HEADER_H)
        .px(16.0)
        .gap(12.0)
        .items_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(
            col()
                .grow(1.0)
                .shrink()
                .child(
                    text("This Computer")
                        .font(type_::BODY_MEDIUM)
                        .color(t.text)
                        .truncate(),
                )
                .child(
                    text(if s.view == View::Terminal {
                        s.terminal.grid_size().map_or_else(
                            || "Local shell".to_owned(),
                            |(c, r)| format!("Local shell · {c}×{r}"),
                        )
                    } else {
                        "Local files".to_owned()
                    })
                    .font(type_::META)
                    .color(t.secondary_text)
                    .truncate(),
                ),
        )
        .child(
            row()
                .gap(2.0)
                .padding(2.0)
                .radius(8.0)
                .fill(t.panel)
                .child(segment("Files", View::Files, s.view, t))
                .child(segment("Terminal", View::Terminal, s.view, t)),
        )
}

pub fn view(s: &App, cx: &mut Cx<App>) -> El {
    let t = s.theme(cx);
    let glassy = s.glassy(cx);
    if let Some(reduce) = s.reduce_motion {
        cx.reduced_motion(reduce);
    }
    let content_fill = if glassy {
        t.background.alpha(f32::from(s.glass.content) / 100.0)
    } else {
        t.background
    };
    let body = match s.view {
        View::Files => row()
            .key("panes")
            .w_full()
            .h_full()
            .min_h(0.0)
            .child(files::view(s, files::Side::Local, &t))
            .children(
                s.remote
                    .as_ref()
                    .map(|_| el().w(1.0).h_full().fill(t.border)),
            )
            .children(
                s.remote
                    .as_ref()
                    .map(|_| files::view(s, files::Side::Remote, &t)),
            ),
        View::Terminal => el()
            .key("terminal-host")
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .child(s.terminal.view(terminal_pane)),
    };
    row()
        .key("root")
        .w_full()
        .h_full()
        .fill(if glassy {
            Color::TRANSPARENT
        } else {
            t.background
        })
        .child(sidebar(s, &t, glassy))
        .child(
            col()
                .key("content")
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .h_full()
                .min_h(0.0)
                .fill(content_fill)
                .child(header(s, &t))
                .child(col().grow(1.0).min_h(0.0).w_full().child(body)),
        )
}

fn setup(s: &mut App, waker: Waker) {
    if let (Some(remote), Some(config)) = (&mut s.remote, &s.config) {
        remote.connect(config.clone(), waker.clone());
    }
    s.waker = Some(waker);
}

fn poll(s: &mut App, _: f64, tx: &mut Tx) -> bool {
    s.terminal.set_scale(tx.scale());
    if !s.focused_once {
        // Rune has no autofocus on `El`: focus the view's list or terminal on
        // the first frame so keys work without a click, as in Vela.
        s.focused_once = true;
        let view = s.view;
        switch(s, view, tx);
    }
    if !s.bridged
        && let Some(waker) = s.waker.clone()
    {
        s.bridged = s.terminal.start_bridge(waker);
    }
    let remote = s.remote.as_mut().is_some_and(remote::Remote::poll);
    s.terminal.poll() | remote
}

fn on_key(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    // Files/Terminal: Ctrl+1/2 (Cmd on macOS), as in Vela.
    match ev.key {
        Key::Command('1') if !ev.mods.shift => switch(s, View::Files, tx),
        Key::Command('2') if !ev.mods.shift => switch(s, View::Terminal, tx),
        _ => return false,
    }
    true
}

pub fn spec() -> AppSpec<App> {
    AppSpec {
        min_size: Some((640.0, 400.0)),
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        scenes: &[
            ("files-light", |s| {
                s.force_dark = Some(false);
                s.view = View::Files;
                s.files.click(0, false, false);
                s.files.click(3, true, false);
            }),
            ("files-dark", |s| {
                s.force_dark = Some(true);
                s.view = View::Files;
                s.files.click(0, false, false);
                s.files.click(3, true, false);
            }),
            ("terminal-light", |s| {
                s.force_dark = Some(false);
                s.terminal.set_theme(s.themes.light.terminal);
                s.view = View::Terminal;
                s.terminal.demo(1100.0 - SIDEBAR_W, 700.0 - HEADER_H);
            }),
            ("terminal-dark", |s| {
                s.force_dark = Some(true);
                s.terminal.set_theme(s.themes.dark.terminal);
                s.view = View::Terminal;
                s.terminal.demo(1100.0 - SIDEBAR_W, 700.0 - HEADER_H);
            }),
        ],
        ..AppSpec::without_init("Vela", (1100.0, 700.0), view)
    }
}

pub fn run() {
    let started = Instant::now();
    let trace = dev::trace_startup();
    let app = App::load();
    let transparent = app.glass.enabled;
    let mut traced = false;
    let mut window = rune::App::new(spec())
        .with_state(app)
        .app_id("vela-rune")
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
