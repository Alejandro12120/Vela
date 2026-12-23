//! Rune key and pointer events in vela-terminal's toolkit-neutral types, and
//! the terminal's own shortcuts.

use alacritty_terminal::term::TermMode;
use rune::{Key, KeyEvent, Mods, PointerButton};
use vela_terminal::{
    imported::OptionAsAlt,
    input::{Keystroke, Modifiers, MouseButton, NavigationDirection},
    keys,
};

/// Terminal shortcuts handled before the PTY sees the key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shortcut {
    Copy,
    Paste,
    SelectAll,
    Grow,
    Shrink,
    Reset,
    NewTab,
    CloseTab,
    NextTab,
    PreviousTab,
}

impl Shortcut {
    /// The action's name, for the `[keys]` dev log.
    pub fn action(self) -> &'static str {
        match self {
            Self::Copy => "terminal::Copy",
            Self::Paste => "terminal::Paste",
            Self::SelectAll => "terminal::SelectAll",
            Self::Grow => "terminal::IncreaseFontSize",
            Self::Shrink => "terminal::DecreaseFontSize",
            Self::Reset => "terminal::ResetFontSize",
            Self::NewTab => "workspace::NewTerminal",
            Self::CloseTab => "workspace::CloseTerminal",
            Self::NextTab => "workspace::NextTerminal",
            Self::PreviousTab => "workspace::PreviousTerminal",
        }
    }
}

fn platform_chord(mods: Mods) -> bool {
    if cfg!(target_os = "macos") {
        mods.cmd && !mods.ctrl && !mods.alt
    } else {
        mods.ctrl && !mods.alt && !mods.logo
    }
}

/// The terminal's shortcuts. macOS: Cmd+C/V/A, Cmd++/=, Cmd+- and Cmd+0,
/// Cmd+T/W and Cmd+Shift+]/[. Linux and Windows: Ctrl+Shift+C/V/A, the font
/// chords by the character the keys produce (`ctrl-*` and `ctrl-+` grow,
/// `ctrl-_` shrinks, `ctrl-=` resets, which covers the Spanish layout's
/// Ctrl+Shift++/-/0 and the US `=` key), Ctrl+Shift+T/W and
/// Ctrl+PageDown/PageUp. Ctrl+Tab and Ctrl+Shift+Tab cycle everywhere.
pub fn shortcut(event: &KeyEvent) -> Option<Shortcut> {
    let m = event.mods;
    if let Key::Tab = event.key
        && m.ctrl
        && !m.alt
        && !m.logo
        && !(cfg!(target_os = "macos") && m.cmd)
    {
        return Some(if m.shift {
            Shortcut::PreviousTab
        } else {
            Shortcut::NextTab
        });
    }
    if !cfg!(target_os = "macos") && m.ctrl && !m.alt && !m.shift && !m.logo {
        match event.key {
            Key::PageDown => return Some(Shortcut::NextTab),
            Key::PageUp => return Some(Shortcut::PreviousTab),
            _ => {}
        }
    }
    let Key::Command(c) = event.key else {
        return None;
    };
    if !platform_chord(m) {
        return None;
    }
    if cfg!(target_os = "macos") {
        return match (c, m.shift) {
            ('c', false) => Some(Shortcut::Copy),
            ('v', false) => Some(Shortcut::Paste),
            ('a', false) => Some(Shortcut::SelectAll),
            ('+' | '=', _) => Some(Shortcut::Grow),
            ('-', false) => Some(Shortcut::Shrink),
            ('0', false) => Some(Shortcut::Reset),
            ('t', false) => Some(Shortcut::NewTab),
            ('w', false) => Some(Shortcut::CloseTab),
            (']' | '}', true) => Some(Shortcut::NextTab),
            ('[' | '{', true) => Some(Shortcut::PreviousTab),
            _ => None,
        };
    }
    match (c, m.shift) {
        ('c', true) => Some(Shortcut::Copy),
        ('v', true) => Some(Shortcut::Paste),
        ('a', true) => Some(Shortcut::SelectAll),
        ('t', true) => Some(Shortcut::NewTab),
        ('w', true) => Some(Shortcut::CloseTab),
        ('*' | '+', _) => Some(Shortcut::Grow),
        ('_', _) => Some(Shortcut::Shrink),
        ('=', _) => Some(Shortcut::Reset),
        _ => None,
    }
}

/// The workspace's chords (Cmd on macOS, Ctrl elsewhere, with 1, 2, 3, comma
/// and S, and Ctrl+F6), which work even while the terminal has focus. Go to is Cmd+K on macOS
/// and Ctrl+Shift+K elsewhere, where Ctrl+K is the shell's.
pub fn workspace_chord(event: &KeyEvent) -> bool {
    let shift = match event.key {
        // F6 alone is the shell's.
        Key::Function(6) => return event.mods.ctrl,
        Key::Command('1' | '2' | '3' | ',' | 's') => false,
        Key::Command('k') => !cfg!(target_os = "macos"),
        _ => return false,
    };
    platform_chord(event.mods) && event.mods.shift == shift
}

pub fn modifiers(m: Mods) -> Modifiers {
    Modifiers {
        control: m.ctrl,
        alt: m.alt,
        shift: m.shift,
        platform: if cfg!(target_os = "macos") {
            m.cmd || m.logo
        } else {
            m.logo
        },
        function: false,
    }
}

/// The engine's keystroke for the same physical key.
pub fn keystroke(event: &KeyEvent) -> Option<Keystroke> {
    let m = event.mods;
    let key: String = match &event.key {
        Key::Text(text) if text == " " && (m.ctrl || m.alt || m.shift) => "space".into(),
        Key::Text(text) => text.clone(),
        Key::Command(' ') => "space".into(),
        Key::Command(c) => c.to_string(),
        Key::Enter => "enter".into(),
        Key::Backspace => "backspace".into(),
        Key::Delete => "delete".into(),
        Key::Left => "left".into(),
        Key::Right => "right".into(),
        Key::Up => "up".into(),
        Key::Down => "down".into(),
        Key::Home => "home".into(),
        Key::End => "end".into(),
        Key::PageUp => "pageup".into(),
        Key::PageDown => "pagedown".into(),
        Key::Insert => "insert".into(),
        Key::Escape => "escape".into(),
        Key::Tab => "tab".into(),
        Key::Function(n) => format!("f{n}"),
        _ => return None,
    };
    Some(Keystroke {
        modifiers: modifiers(m),
        key,
        key_char: match &event.key {
            Key::Text(text) => Some(text.clone()),
            _ => None,
        },
    })
}

/// Whether Alt acts as Meta for this key under the imported option.
/// Rune reports which Option key is down only through the input method
/// (`El::ime_option_as_alt_mode`), so Left and Right count as either.
pub fn option_as_meta(option: OptionAsAlt, mods: Mods) -> bool {
    mods.alt && option != OptionAsAlt::No
}

/// The bytes a key sends to the PTY: the escape encoding first, then the
/// typed text. Ctrl or Super chords that encode to nothing send nothing.
pub fn bytes(event: &KeyEvent, mode: TermMode, option_as_meta: bool) -> Option<Vec<u8>> {
    let stroke = keystroke(event)?;
    if stroke.modifiers.platform {
        return None;
    }
    if let Some(esc) = keys::to_esc_str(&stroke, mode, option_as_meta) {
        return Some(esc.as_bytes().to_vec());
    }
    let m = event.mods;
    match &event.key {
        // Ctrl+Alt types text on AltGr layouts; Ctrl alone is a chord.
        Key::Text(text) if !(m.ctrl && !m.alt) => Some(text.as_bytes().to_vec()),
        _ => None,
    }
}

pub fn mouse_button(button: PointerButton) -> Option<MouseButton> {
    Some(match button {
        PointerButton::Primary => MouseButton::Left,
        PointerButton::Secondary => MouseButton::Right,
        PointerButton::Middle => MouseButton::Middle,
        PointerButton::Back => MouseButton::Navigate(NavigationDirection::Back),
        PointerButton::Forward => MouseButton::Navigate(NavigationDirection::Forward),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    //! vela-terminal holds the cases of each encoding. These prove that Rune's
    //! key events reach it with their key, modifiers and mode.
    use super::*;

    fn ev(key: Key, mods: Mods) -> KeyEvent {
        KeyEvent { key, mods }
    }

    fn ctrl() -> Mods {
        Mods {
            ctrl: true,
            cmd: !cfg!(target_os = "macos"),
            ..Mods::NONE
        }
    }

    #[test]
    fn key_events_send_the_bytes_of_the_engine() {
        let text = |text: &str| Key::Text(text.into());
        let (plain, app) = (TermMode::empty(), TermMode::APP_CURSOR);
        let ctrl_alt = Mods {
            alt: true,
            ..ctrl()
        };
        let cases: [(&str, Key, Mods, TermMode, Option<&str>); 25] = [
            ("text", text("é"), Mods::NONE, plain, Some("é")),
            ("Return", Key::Enter, Mods::NONE, plain, Some("\r")),
            ("Shift+Return", Key::Enter, Mods::SHIFT, plain, Some("\n")),
            ("Backspace", Key::Backspace, Mods::NONE, plain, Some("\x7f")),
            ("Tab", Key::Tab, Mods::NONE, plain, Some("\t")),
            ("Shift+Tab", Key::Tab, Mods::SHIFT, plain, Some("\x1b[Z")),
            ("Escape", Key::Escape, Mods::NONE, plain, Some("\x1b")),
            ("F5", Key::Function(5), Mods::NONE, plain, Some("\x1b[15~")),
            ("Up", Key::Up, Mods::NONE, plain, Some("\x1b[A")),
            ("Down", Key::Down, Mods::NONE, plain, Some("\x1b[B")),
            ("Right", Key::Right, Mods::NONE, plain, Some("\x1b[C")),
            ("Left", Key::Left, Mods::NONE, plain, Some("\x1b[D")),
            ("Up, application", Key::Up, Mods::NONE, app, Some("\x1bOA")),
            (
                "Home, application",
                Key::Home,
                Mods::NONE,
                app,
                Some("\x1bOH"),
            ),
            ("Shift+End", Key::End, Mods::SHIFT, plain, Some("\x1b[1;2F")),
            ("Alt+Up", Key::Up, Mods::ALT, plain, Some("\x1b[1;3A")),
            ("Ctrl+A", Key::Command('a'), ctrl(), plain, Some("\x01")),
            ("Ctrl+Z", Key::Command('z'), ctrl(), plain, Some("\x1a")),
            ("Ctrl+[", Key::Command('['), ctrl(), plain, Some("\x1b")),
            ("Ctrl+Space", text(" "), ctrl(), plain, Some("\0")),
            (
                "Ctrl+Backspace",
                Key::Backspace,
                ctrl(),
                plain,
                Some("\x08"),
            ),
            ("Ctrl never types its text", text("ñ"), ctrl(), plain, None),
            ("AltGr types", text("@"), ctrl_alt, plain, Some("@")),
            // On macOS Option types unless the terminal's configuration says
            // otherwise.
            (
                "Alt+B",
                text("b"),
                Mods::ALT,
                plain,
                Some(if cfg!(target_os = "macos") {
                    "b"
                } else {
                    "\x1bb"
                }),
            ),
            (
                "Alt+.",
                text("."),
                Mods::ALT,
                plain,
                Some(if cfg!(target_os = "macos") {
                    "."
                } else {
                    "\x1b."
                }),
            ),
        ];
        for (name, key, mods, mode, expected) in cases {
            let sent = bytes(&ev(key, mods), mode, false);
            assert_eq!(sent.as_deref(), expected.map(str::as_bytes), "{name}");
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn linux_shortcuts_cover_spanish_and_us_layouts() {
        let ctrl_shift = Mods {
            shift: true,
            ..ctrl()
        };
        let s = |c, m| shortcut(&ev(Key::Command(c), m));
        assert_eq!(s('c', ctrl_shift), Some(Shortcut::Copy));
        assert_eq!(s('v', ctrl_shift), Some(Shortcut::Paste));
        assert_eq!(s('a', ctrl_shift), Some(Shortcut::SelectAll));
        assert_eq!(s('t', ctrl_shift), Some(Shortcut::NewTab));
        assert_eq!(s('w', ctrl_shift), Some(Shortcut::CloseTab));
        // Ctrl+C/V/A/T/W reach the shell.
        for c in ['c', 'v', 'a', 't', 'w'] {
            assert_eq!(s(c, ctrl()), None, "ctrl-{c}");
        }
        // Spanish layout: Ctrl+Shift+'+' types '*', Ctrl+Shift+'-' '_',
        // Ctrl+Shift+0 '='. US layout: Ctrl+Shift+'=' types '+'.
        assert_eq!(s('*', ctrl_shift), Some(Shortcut::Grow));
        assert_eq!(s('_', ctrl_shift), Some(Shortcut::Shrink));
        assert_eq!(s('=', ctrl_shift), Some(Shortcut::Reset));
        assert_eq!(s('+', ctrl_shift), Some(Shortcut::Grow));
        // Unshifted Ctrl+'-' and Ctrl+0 are not bound.
        assert_eq!(s('-', ctrl()), None);
        assert_eq!(s('0', ctrl()), None);
        let named = |key, m| shortcut(&ev(key, m));
        assert_eq!(named(Key::PageDown, ctrl()), Some(Shortcut::NextTab));
        assert_eq!(named(Key::PageUp, ctrl()), Some(Shortcut::PreviousTab));
        assert_eq!(named(Key::Tab, ctrl()), Some(Shortcut::NextTab));
        assert_eq!(named(Key::Tab, ctrl_shift), Some(Shortcut::PreviousTab));
        assert!(workspace_chord(&ev(Key::Command('1'), ctrl())));
        assert!(workspace_chord(&ev(Key::Command('s'), ctrl())));
        assert!(!workspace_chord(&ev(Key::Command('s'), ctrl_shift)));
        // Ctrl+K cuts to the end of the line in the shell.
        assert!(workspace_chord(&ev(Key::Command('k'), ctrl_shift)));
        assert!(!workspace_chord(&ev(Key::Command('k'), ctrl())));
        let ctrl_k = bytes(&ev(Key::Command('k'), ctrl()), TermMode::empty(), false);
        assert_eq!(ctrl_k.as_deref(), Some(&b"\x0b"[..]));
    }

    #[test]
    fn pointer_buttons_and_modifiers() {
        assert_eq!(
            mouse_button(PointerButton::Primary),
            Some(MouseButton::Left)
        );
        assert_eq!(
            mouse_button(PointerButton::Middle),
            Some(MouseButton::Middle)
        );
        let m = modifiers(Mods {
            shift: true,
            ..ctrl()
        });
        assert!(m.control && m.shift && !m.alt);
    }
}
