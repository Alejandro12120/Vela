//! The integrated terminal on Rune, over the GPUI-free engine in
//! `crates/vela-terminal`: the surface (`surface.rs`, GPUI's `element.rs` and
//! `view.rs`), Rune input (`input.rs`), the tabs of a connection (`tabs.rs`,
//! GPUI's `terminal_workspace.rs`) and the state every terminal shares: the
//! imported configuration, the font size override and Copy on Select.

pub mod input;
pub mod surface;
pub mod tabs;

use std::{rc::Rc, sync::OnceLock};

use vela_core::{appearance::TerminalColors, settings::TerminalColorSource};
use vela_terminal::imported::ImportedConfig;

pub use surface::TermPane;
pub use tabs::Terminals;

use crate::external_terminal::ExternalTerminals;

pub const MIN_FONT: f32 = 6.;
pub const MAX_FONT: f32 = 48.;

/// Routes the engine's app hooks to vela-rune's theme and dev modules.
pub fn install_hooks() {
    vela_terminal::hooks::install(vela_terminal::hooks::Hooks {
        monospace: crate::theme::monospace,
        family_eq: crate::theme::family_key_eq,
        log: |message| crate::dev::log(message),
        conf_override: crate::dev::terminal_conf,
    });
}

/// The installed font families, read once (GPUI's `FontNames`).
pub fn font_names() -> &'static [String] {
    static NAMES: OnceLock<Vec<String>> = OnceLock::new();
    NAMES.get_or_init(|| {
        rune::text::installed_families()
            .iter()
            .map(|family| family.name().to_owned())
            .collect()
    })
}

/// What every terminal shares, as GPUI's `ImportedGlobal`, `FontSize` and
/// `CopyOnSelect` globals.
pub struct Shared {
    /// The configuration as read from the configuration source.
    pub imported: Rc<ImportedConfig>,
    /// Cmd/Ctrl +/-/0 and the saved `terminal_font_size`.
    pub font_override: Option<f32>,
    /// `VELA_DEV_TERMINAL_FONT_SIZE` wins for the run and is never saved.
    pub dev_font: bool,
    /// The saved Copy on Select preference; `None` follows the import.
    pub copy_on_select: Option<bool>,
    pub color_source: TerminalColorSource,
    /// The theme's terminal colours, as last drawn.
    pub theme: Option<TerminalColors>,
    pub glassy: bool,
    pub external: ExternalTerminals,
    /// Pixels per point, from the last terminal layout.
    pub scale: f32,
    pub next_id: u64,
    pub config_generation: u64,
    /// Bumped when the font size changes, to debounce saving it.
    pub font_generation: u64,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            imported: Rc::new(ImportedConfig::default()),
            font_override: None,
            dev_font: false,
            copy_on_select: None,
            color_source: TerminalColorSource::default(),
            theme: None,
            glassy: false,
            external: ExternalTerminals::default(),
            scale: 1.,
            next_id: 1,
            config_generation: 0,
            font_generation: 0,
        }
    }
}

impl Shared {
    /// GPUI's `font_size::initialize`: the dev override first.
    pub fn new(dev_size: Option<f32>) -> Self {
        let mut shared = Self::default();
        if let Some(size) = dev_size {
            let size = size.clamp(MIN_FONT, MAX_FONT);
            shared.font_override = Some(size);
            shared.dev_font = true;
            crate::dev::log(format!("Terminal: font size {size}"));
        }
        shared
    }

    /// GPUI's `font_size::apply_saved`: the saved preference, unless a dev
    /// override holds the run.
    pub fn apply_saved(&mut self, saved: Option<f32>) {
        if self.dev_font {
            return;
        }
        if let Some(saved) = saved {
            self.font_override = Some(saved.clamp(MIN_FONT, MAX_FONT));
        }
    }

    pub fn effective_size(&self, imported: f32) -> f32 {
        self.font_override.unwrap_or(imported)
    }

    /// GPUI's `font_size::increase`/`decrease`. True when the size changed.
    pub fn adjust(&mut self, imported: f32, delta: f32) -> bool {
        let current = self.font_override.unwrap_or(imported);
        let next = (current + delta).clamp(MIN_FONT, MAX_FONT);
        if self.font_override == Some(next) {
            return false;
        }
        self.font_override = Some(next);
        crate::dev::log(format!("Terminal: font size {next}"));
        true
    }

    /// GPUI's `font_size::reset`. True when an override was cleared.
    pub fn reset(&mut self, imported: f32) -> bool {
        if self.font_override.take().is_some() {
            crate::dev::log(format!("Terminal: font size {imported}"));
            true
        } else {
            false
        }
    }

    /// GPUI's `copy_on_select::enabled` after a finished selection.
    pub fn copy_on_select(&self, imported_default: bool) -> bool {
        should_copy(true, self.copy_on_select, imported_default)
    }
}

pub fn should_copy(
    finished_selection: bool,
    setting: Option<bool>,
    imported_default: bool,
) -> bool {
    finished_selection && setting.unwrap_or(imported_default)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dev_override_is_not_replaced_by_the_saved_size() {
        let mut shared = Shared::new(Some(20.));
        shared.apply_saved(Some(13.));
        assert_eq!(shared.effective_size(11.), 20.);
        let mut shared = Shared::new(None);
        shared.apply_saved(Some(13.));
        assert_eq!(shared.effective_size(11.), 13.);
    }

    #[test]
    fn saved_sizes_are_clamped_and_dev_overrides_win() {
        let mut shared = Shared::new(None);
        shared.apply_saved(Some(100.));
        assert_eq!(shared.font_override, Some(48.));
        shared.apply_saved(Some(9.));
        assert_eq!(shared.font_override, Some(9.));
        let mut dev = Shared::new(Some(20.));
        dev.apply_saved(Some(13.));
        assert_eq!(dev.font_override, Some(20.));
    }

    #[test]
    fn shortcuts_and_reset_update_the_saved_override() {
        let mut shared = Shared::new(None);
        shared.apply_saved(Some(13.));
        assert!(shared.adjust(11., 1.));
        assert_eq!(shared.font_override, Some(14.));
        assert!(shared.adjust(11., -1.));
        assert_eq!(shared.font_override, Some(13.));
        assert!(shared.reset(11.));
        assert_eq!(shared.font_override, None);
        assert!(!shared.reset(11.));
    }

    #[test]
    fn copy_on_select_needs_a_finished_selection_and_an_enabled_setting() {
        assert!(!should_copy(false, Some(true), true));
        assert!(should_copy(true, Some(true), false));
        assert!(!should_copy(true, Some(false), true));
        assert!(should_copy(true, None, true));
        assert!(!should_copy(true, None, false));
        let mut shared = Shared::default();
        assert!(shared.copy_on_select(true));
        shared.copy_on_select = Some(false);
        assert!(!shared.copy_on_select(true));
    }
}

#[cfg(all(test, unix))]
#[path = "tests.rs"]
mod workspace_tests;
