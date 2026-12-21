//! Platform shortcut labels, as GPUI's `keybindings::shortcut`.

pub const fn shortcut(mac: &'static str, other: &'static str) -> &'static str {
    if cfg!(target_os = "macos") {
        mac
    } else {
        other
    }
}
