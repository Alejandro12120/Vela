//! `VELA_DEV_*` development hooks, with the same names and grammar as
//! `crates/vela-app/src/dev.rs`. They are read only in tests and with the
//! `dev` Cargo feature.

use std::{io, path::PathBuf};

use vela_core::{ConnectionSpec, config};

fn value(key: &str) -> Option<String> {
    if cfg!(any(test, feature = "dev")) {
        std::env::var(key).ok()
    } else {
        None
    }
}

#[cfg(test)]
thread_local! {
    /// Lets a test own the configuration directory without touching the
    /// process environment.
    pub static TEST_CONFIG: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

fn config_override() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(dir) = TEST_CONFIG.with(|dir| dir.borrow().clone()) {
        return Some(dir);
    }
    value("VELA_CONFIG_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

pub fn config_directory() -> io::Result<PathBuf> {
    config_override().map_or_else(config::default_directory, Ok)
}

/// Only the real configuration directory may be migrated from vSCP.
pub fn uses_default_config() -> bool {
    config_override().is_none()
}

pub fn isolate_known_hosts(spec: &mut ConnectionSpec) {
    if let Some(dir) = config_override() {
        spec.known_hosts = Some(dir.join("known_hosts"));
    }
}

pub fn autoconnect() -> Option<String> {
    value("VELA_DEV_AUTOCONNECT")
}

/// `VELA_DEV_THEME=light|dark`: `Some(true)` for dark.
pub fn appearance() -> Option<bool> {
    match value("VELA_DEV_THEME").as_deref() {
        Some("light") => Some(false),
        Some("dark") => Some(true),
        _ => None,
    }
}

pub fn theme_ids() -> Option<(String, String)> {
    let value = value("VELA_DEV_THEME_ID")?;
    Some(match value.split_once(',') {
        Some((light, dark)) => (light.into(), dark.into()),
        None => (value.clone(), value),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerState {
    Connecting,
    ConnectingCancel,
    Error,
    ErrorDetails,
    ErrorAuth,
}

pub fn server_state() -> Option<ServerState> {
    match value("VELA_DEV_SERVER_STATE").as_deref() {
        Some("connecting") => Some(ServerState::Connecting),
        Some("connecting-cancel") => Some(ServerState::ConnectingCancel),
        Some("error") => Some(ServerState::Error),
        Some("error-details") => Some(ServerState::ErrorDetails),
        Some("error-auth") => Some(ServerState::ErrorAuth),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UpdatePreview {
    Checking,
    Available,
    Confirm,
    Installing(f32),
    Error,
}

pub fn update_state() -> Option<UpdatePreview> {
    let raw = value("VELA_DEV_UPDATE_STATE")?;
    if let Some(pct) = raw.strip_prefix("installing:") {
        let pct = pct.parse::<f32>().ok()?.clamp(0., 100.);
        return Some(UpdatePreview::Installing(pct / 100.));
    }
    match raw.as_str() {
        "checking" => Some(UpdatePreview::Checking),
        "available" => Some(UpdatePreview::Available),
        "confirm" => Some(UpdatePreview::Confirm),
        "installing" => Some(UpdatePreview::Installing(0.45)),
        "error" => Some(UpdatePreview::Error),
        _ => None,
    }
}

pub fn hide_sidebar() -> bool {
    value("VELA_DEV_HIDE_SIDEBAR").as_deref() == Some("1")
}

fn flag(key: &str) -> Option<bool> {
    match value(key)?.as_str() {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

pub fn reduce_transparency() -> Option<bool> {
    flag("VELA_DEV_REDUCE_TRANSPARENCY")
}

/// `1` or `0` overrides the system "reduce motion" setting.
pub fn reduce_motion() -> Option<bool> {
    flag("VELA_DEV_REDUCE_MOTION")
}

pub fn glass() -> Option<vela_core::appearance::Glass> {
    use crate::components::slider::{MAX, MIN};
    let value = value("VELA_DEV_GLASS")?;
    let (chrome, content) = value.split_once(',')?;
    let (chrome, content) = (chrome.parse().ok()?, content.parse().ok()?);
    ((MIN..=MAX).contains(&chrome) && (MIN..=MAX).contains(&content)).then_some(
        vela_core::appearance::Glass {
            enabled: true,
            chrome,
            content,
        },
    )
}

/// `VELA_DEV_KEX=pq|classical|unknown`, the raw value.
pub fn kex() -> Option<String> {
    value("VELA_DEV_KEX")
}

pub fn logging() -> bool {
    value("VELA_DEV_LOG").as_deref() == Some("1")
}

pub fn log(message: impl std::fmt::Display) {
    if logging() {
        eprintln!("Vela: {message}");
    }
}

pub fn window_width() -> Option<f32> {
    value("VELA_DEV_WINDOW_WIDTH")
        .and_then(|value| value.parse::<u16>().ok())
        .filter(|&width| width >= 640)
        .map(f32::from)
}

/// GPUI maps this to `WindowKind::Floating`. Rune has no window kind, and
/// on Hyprland neither app floats from it (captures use the exec rule), so
/// the Rune app reads it only for parity and the window stays normal.
pub fn floating_window() -> bool {
    value("VELA_DEV_WINDOW_FLOAT").as_deref() == Some("1")
}

pub fn row_menu() -> Option<String> {
    value("VELA_DEV_ROW_MENU")
}

/// `<name>:<dy>` holds that server's card dragged `dy` px from its slot.
pub fn drag() -> Option<(String, f32)> {
    let value = value("VELA_DEV_DRAG")?;
    let (name, dy) = value.rsplit_once(':')?;
    Some((name.to_owned(), dy.parse().ok()?))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FormRequest {
    New,
    Edit(String),
    Duplicate(String),
}

pub fn form() -> Option<FormRequest> {
    let value = value("VELA_DEV_FORM")?;
    match value.split_once(':') {
        Some(("edit", name)) => Some(FormRequest::Edit(name.to_owned())),
        Some(("duplicate", name)) => Some(FormRequest::Duplicate(name.to_owned())),
        None if value == "new" => Some(FormRequest::New),
        _ => None,
    }
}

pub fn form_file() -> Option<PathBuf> {
    value("VELA_DEV_FORM_FILE").map(PathBuf::from)
}

pub fn form_key() -> Option<String> {
    value("VELA_DEV_FORM_KEY")
}

pub fn form_advanced() -> bool {
    value("VELA_DEV_FORM_ADVANCED").as_deref() == Some("1")
}

pub fn form_password() -> bool {
    value("VELA_DEV_FORM_PASSWORD").as_deref() == Some("1")
}

pub fn prompt() -> Option<String> {
    value("VELA_DEV_PROMPT")
}

/// `VELA_TRACE_STARTUP=1` prints the first-frame startup time (any build).
pub fn trace_startup() -> bool {
    std::env::var("VELA_TRACE_STARTUP").is_ok_and(|value| value == "1")
}

pub fn update_base_url() -> Option<String> {
    value("VELA_DEV_UPDATE_URL")
}

pub fn update_pubkey() -> Option<String> {
    value("VELA_DEV_UPDATE_PUBKEY")
}

pub fn update_version() -> Option<String> {
    value("VELA_DEV_UPDATE_VERSION")
}

/// `VELA_DEV_FORM_ICONS=1` opens the form's sidebar icon picker (Rune only:
/// the GPUI form has no picker).
pub fn form_icons() -> bool {
    value("VELA_DEV_FORM_ICONS").as_deref() == Some("1")
}

/// `VELA_DEV_VIEW=terminal` opens the Terminal view after autoconnect.
pub fn terminal_view() -> bool {
    value("VELA_DEV_VIEW").as_deref() == Some("terminal")
}

/// `VELA_DEV_TERMINAL_TABS=<1–32>`: tabs opened with `VELA_DEV_VIEW=terminal`.
pub fn terminal_tabs() -> usize {
    value("VELA_DEV_TERMINAL_TABS")
        .and_then(|value| value.parse().ok())
        .unwrap_or(1)
        .clamp(1, 32)
}

/// `VELA_DEV_TERMINAL_INPUT`, with `\n`, `\r` and `\\` decoded.
pub fn terminal_input() -> Option<String> {
    // An empty write keeps the PTY event loop polling for writability.
    value("VELA_DEV_TERMINAL_INPUT")
        .filter(|text| !text.is_empty())
        .map(|text| decode_escapes(&text))
}

fn decode_escapes(text: &str) -> String {
    let mut chars = text.chars().peekable();
    let mut input = String::new();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            let escaped = match chars.peek() {
                Some('n') => Some('\n'),
                Some('r') => Some('\r'),
                Some('\\') => Some('\\'),
                _ => None,
            };
            if let Some(escaped) = escaped {
                chars.next();
                input.push(escaped);
                continue;
            }
        }
        input.push(ch);
    }
    input
}

pub fn terminal_root() -> Option<PathBuf> {
    value("VELA_DEV_TERMINAL_ROOT").map(PathBuf::from)
}

/// `VELA_DEV_TERMINAL_CONF=<id>:<path>`, or the `VELA_DEV_KITTY_CONF` alias.
pub fn terminal_conf() -> Option<(String, PathBuf)> {
    if let Some(value) = value("VELA_DEV_TERMINAL_CONF")
        && let Some((id, path)) = value.split_once(':')
    {
        return Some((id.to_owned(), PathBuf::from(path)));
    }
    value("VELA_DEV_KITTY_CONF").map(|path| ("kitty".into(), PathBuf::from(path)))
}

pub fn terminal_font_size() -> Option<f32> {
    value("VELA_DEV_TERMINAL_FONT_SIZE")
        .and_then(|value| value.parse::<f32>().ok())
        .filter(|size| size.is_finite() && *size > 0.)
}

/// `VELA_DEV_EDITOR=none` suppresses editor and external terminal launches.
pub fn launches_suppressed() -> bool {
    value("VELA_DEV_EDITOR").as_deref() == Some("none")
}

#[cfg(test)]
mod tests {
    #[test]
    fn terminal_input_decodes_escapes() {
        assert_eq!(super::decode_escapes(r"ls\n\\x\q"), "ls\n\\x\\q");
        assert_eq!(super::decode_escapes(r"a\rb"), "a\rb");
    }
}
