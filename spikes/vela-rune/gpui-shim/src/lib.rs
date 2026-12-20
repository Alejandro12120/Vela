//! The GPUI types that `crates/vela-app/src/terminal/{keys,mouse,imported}.rs` and
//! `crates/vela-app/src/file_metadata.rs` name, reimplemented without GPUI so the spike compiles those files unchanged.
//!
//! Only the subset those files and their unit tests use: `Keystroke` with
//! `parse`/`parse_with_os`, `Modifiers`, `MouseButton`, `OperatingSystem`,
//! `SharedString` (for `file_metadata.rs`) and an empty `Global` marker trait. Field names and the keystroke grammar follow
//! gpui-pre 0.3.11 (`ctrl-shift-a`, `alt--` for the minus key).

/// Marker trait standing in for `gpui::Global`.
pub trait Global {}

/// Immutable shared string standing in for `gpui::SharedString`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SharedString(std::sync::Arc<str>);

impl SharedString {
    pub fn new(text: impl AsRef<str>) -> Self {
        Self(text.as_ref().into())
    }

    pub fn new_static(text: &'static str) -> Self {
        Self(text.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::ops::Deref for SharedString {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for SharedString {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for SharedString {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for SharedString {
    fn from(text: String) -> Self {
        Self(text.into())
    }
}

impl From<&'static str> for SharedString {
    fn from(text: &'static str) -> Self {
        Self(text.into())
    }
}

impl PartialEq<str> for SharedString {
    fn eq(&self, other: &str) -> bool {
        &*self.0 == other
    }
}

impl PartialEq<&str> for SharedString {
    fn eq(&self, other: &&str) -> bool {
        &*self.0 == *other
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Modifiers {
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
    /// Command on macOS, Super/Windows elsewhere.
    pub platform: bool,
    pub function: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Keystroke {
    pub modifiers: Modifiers,
    /// GPUI key name: `a`, `enter`, `up`, `f5`, `-`, ` `.
    pub key: String,
    pub key_char: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperatingSystem {
    Mac,
    Linux,
    Windows,
}

impl OperatingSystem {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Mac
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Linux
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct InvalidKeystroke(pub String);

impl Keystroke {
    pub fn parse(source: &str) -> Result<Self, InvalidKeystroke> {
        Self::parse_with_os(source, OperatingSystem::current())
    }

    /// `mod-mod-key`, where a trailing `-` (as in `ctrl--`) is the minus key.
    pub fn parse_with_os(source: &str, os: OperatingSystem) -> Result<Self, InvalidKeystroke> {
        let (mods, key) = if source == "-" {
            ("", "-")
        } else if let Some(rest) = source.strip_suffix("--") {
            (rest, "-")
        } else {
            match source.rsplit_once('-') {
                Some((mods, key)) => (mods, key),
                None => ("", source),
            }
        };
        if key.is_empty() {
            return Err(InvalidKeystroke(source.into()));
        }
        let mut modifiers = Modifiers::default();
        for component in mods.split('-').filter(|c| !c.is_empty()) {
            match component {
                "ctrl" | "control" => modifiers.control = true,
                "alt" | "option" => modifiers.alt = true,
                "shift" => modifiers.shift = true,
                "fn" => modifiers.function = true,
                "cmd" | "super" | "win" | "platform" => modifiers.platform = true,
                "secondary" if os == OperatingSystem::Mac => modifiers.platform = true,
                "secondary" => modifiers.control = true,
                _ => return Err(InvalidKeystroke(source.into())),
            }
        }
        Ok(Self {
            modifiers,
            key: key.into(),
            key_char: None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NavigationDirection {
    Back,
    Forward,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Navigate(NavigationDirection),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gpui_keystroke_grammar() {
        let ks = Keystroke::parse_with_os("ctrl-shift-a", OperatingSystem::Mac).unwrap();
        assert!(ks.modifiers.control && ks.modifiers.shift && !ks.modifiers.alt);
        assert_eq!(ks.key, "a");
        assert_eq!(Keystroke::parse("alt--").unwrap().key, "-");
        assert_eq!(Keystroke::parse("alt- ").unwrap().key, " ");
        assert_eq!(Keystroke::parse("home").unwrap().key, "home");
        assert!(Keystroke::parse("hyper-a").is_err());
    }
}
