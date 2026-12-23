//! Toolkit-neutral input for the key and mouse encoders.
//!
//! The keystroke grammar joins modifiers and key with `-`: `ctrl-shift-a`,
//! `alt--` for the minus key.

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
    /// The key's name: `a`, `enter`, `up`, `f5`, `-`, `space`.
    pub key: String,
    /// The text the key produces, when it produces any.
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

    /// `mod-mod-key`, where a trailing `-` (as in `ctrl--`) is the minus key
    /// and `secondary` is Cmd on macOS and Ctrl elsewhere.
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
    fn parses_keystroke_grammar() {
        let ks = Keystroke::parse_with_os("ctrl-shift-a", OperatingSystem::Mac).unwrap();
        assert!(ks.modifiers.control && ks.modifiers.shift && !ks.modifiers.alt);
        assert_eq!(ks.key, "a");
        assert_eq!(Keystroke::parse("alt--").unwrap().key, "-");
        assert_eq!(Keystroke::parse("home").unwrap().key, "home");
        assert!(
            Keystroke::parse_with_os("secondary-c", OperatingSystem::Mac)
                .unwrap()
                .modifiers
                .platform
        );
        assert!(
            Keystroke::parse_with_os("secondary-c", OperatingSystem::Linux)
                .unwrap()
                .modifiers
                .control
        );
        assert!(Keystroke::parse("hyper-a").is_err());
    }
}
