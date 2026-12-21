//! What the engine asks of the app that embeds it.
//!
//! The engine used to call `crate::theme` and `crate::dev` in vela-app
//! directly. Those now come through these hooks, installed once at startup
//! with [`install`]. Without an installed set, [`Hooks::default`] applies:
//! fontconfig-free `monospace`, the normalized family comparison, no dev log
//! and no configuration override.

use std::{path::PathBuf, sync::OnceLock};

#[derive(Clone, Copy)]
pub struct Hooks {
    /// The monospace family used when the imported one is missing.
    pub monospace: fn() -> &'static str,
    /// Whether two font family names name the same family.
    pub family_eq: fn(&str, &str) -> bool,
    /// Prints a `VELA_DEV_LOG` line.
    pub log: fn(&str),
    /// `VELA_DEV_TERMINAL_CONF`/`VELA_DEV_KITTY_CONF`: a source id and file
    /// that replace that source's discovery.
    pub conf_override: fn() -> Option<(String, PathBuf)>,
}

impl Default for Hooks {
    fn default() -> Self {
        Self {
            monospace: || "monospace",
            family_eq: family_key_eq,
            log: |_| {},
            conf_override: || None,
        }
    }
}

static HOOKS: OnceLock<Hooks> = OnceLock::new();

/// Installs the app's hooks. Only the first call takes effect, so a test
/// harness and the app can both call it.
pub fn install(hooks: Hooks) {
    let _ = HOOKS.set(hooks);
}

fn get() -> Hooks {
    HOOKS.get().copied().unwrap_or_default()
}

pub fn monospace() -> &'static str {
    (get().monospace)()
}

pub fn family_eq(left: &str, right: &str) -> bool {
    (get().family_eq)(left, right)
}

pub fn log(message: impl std::fmt::Display) {
    (get().log)(&message.to_string());
}

pub fn conf_override() -> Option<(String, PathBuf)> {
    (get().conf_override)()
}

/// Font family names compare without case, spaces or hyphens, as fontconfig
/// and CoreText do: "JetBrainsMono Nerd Font" equals "jetbrains-mono nerdfont".
pub fn family_key_eq(left: &str, right: &str) -> bool {
    fn normalized(value: &str) -> impl Iterator<Item = u8> + '_ {
        value
            .bytes()
            .filter(|byte| !byte.is_ascii_whitespace() && *byte != b'-')
            .map(|byte| byte.to_ascii_lowercase())
    }
    normalized(left).eq(normalized(right))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn family_comparison_ignores_case_spaces_and_hyphens() {
        assert!(family_key_eq(
            "JetBrainsMono Nerd Font",
            "jetbrains-mono nerdfont"
        ));
        assert!(!family_key_eq("Fira Code", "Fira Mono"));
    }
}
