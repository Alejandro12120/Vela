//! The `crate::dev::*` helpers the included vela-app terminal files call,
//! plus the spike's own development switches. Unlike vela-app these read the
//! environment in every build (the spike has no `dev` feature).

use std::{io, path::PathBuf};

fn value(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|value| !value.is_empty())
}

pub fn config_directory() -> io::Result<PathBuf> {
    value("VELA_CONFIG_DIR").map_or_else(vela_core::config::default_directory, |dir| {
        Ok(PathBuf::from(dir))
    })
}

pub fn logging() -> bool {
    value("VELA_DEV_LOG").as_deref() == Some("1")
}

pub fn log(message: impl std::fmt::Display) {
    if logging() {
        eprintln!("Vela: {message}");
    }
}

// copied from crates/vela-app/src/dev.rs (`terminal_conf`, `terminal_font_size`).
pub fn terminal_conf() -> Option<(String, PathBuf)> {
    if let Some(value) = value("VELA_DEV_TERMINAL_CONF")
        && let Some((id, path)) = value.split_once(':')
    {
        return Some((id.to_owned(), PathBuf::from(path)));
    }
    value("VELA_DEV_KITTY_CONF").map(|path| ("kitty".into(), PathBuf::from(path)))
}

pub fn terminal_font_size() -> Option<f32> {
    value("VELA_DEV_TERMINAL_FONT_SIZE").and_then(|size| size.parse().ok())
}

/// `VELA_DEV_THEME=light|dark` overrides the system appearance.
pub fn theme() -> Option<bool> {
    match value("VELA_DEV_THEME").as_deref() {
        Some("dark") => Some(true),
        Some("light") => Some(false),
        _ => None,
    }
}

/// `VELA_DEV_VIEW=terminal` starts in the terminal view.
pub fn start_in_terminal() -> bool {
    value("VELA_DEV_VIEW").as_deref() == Some("terminal")
}

/// `VELA_DEV_LOCAL_ROOT=<absolute path>` sets the local pane's starting folder.
pub fn local_root() -> Option<PathBuf> {
    value("VELA_DEV_LOCAL_ROOT").map(PathBuf::from)
}

/// `VELA_DEV_TERMINAL_INPUT=<text>` is sent once after the shell starts.
pub fn terminal_input() -> Option<String> {
    value("VELA_DEV_TERMINAL_INPUT").map(|text| {
        text.replace("\\n", "\n")
            .replace("\\r", "\r")
            .replace("\\\\", "\\")
    })
}

/// `VELA_DEV_REDUCE_MOTION=1|0` and `VELA_DEV_REDUCE_TRANSPARENCY=1|0`.
pub fn flag(key: &str) -> Option<bool> {
    match value(key).as_deref() {
        Some("1") => Some(true),
        Some("0") => Some(false),
        _ => None,
    }
}

pub fn trace_startup() -> bool {
    value("VELA_TRACE_STARTUP").as_deref() == Some("1")
}
