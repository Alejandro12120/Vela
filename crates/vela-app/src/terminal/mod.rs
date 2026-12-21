// Adapted from Zed crates/terminal/src/terminal.rs (v1.27.0), GPL-3.0-or-later.

//! The GPUI terminal: element, view, font size and copy-on-select. The
//! engine, PTY, imported configuration, palette and key/mouse encoding live
//! in the `vela-terminal` crate; `input` converts GPUI events for it.

pub(crate) use vela_terminal::{colors, imported, keys, mouse};
pub(crate) mod copy_on_select;
mod element;
#[cfg(test)]
pub(crate) use element::benchmark_prepaint;
pub(crate) mod font_size;
mod input;
pub(crate) mod view;

use vela_terminal::{GridSize, Redraw, Terminal, imported::ImportedConfig};

/// The imported terminal configuration, shared through GPUI as a global.
#[derive(Clone)]
pub(crate) struct ImportedGlobal(pub ImportedConfig);

impl gpui::Global for ImportedGlobal {}

pub(crate) fn imported_config(cx: &gpui::App) -> Option<&ImportedConfig> {
    cx.try_global::<ImportedGlobal>().map(|global| &global.0)
}

/// Routes the engine's app hooks to vela-app's theme and dev modules.
pub(crate) fn install_hooks() {
    vela_terminal::hooks::install(vela_terminal::hooks::Hooks {
        monospace: crate::theme::monospace,
        family_eq: crate::theme::family_key_eq,
        log: |message| crate::dev::log(message),
        conf_override: crate::dev::terminal_conf,
    });
}
