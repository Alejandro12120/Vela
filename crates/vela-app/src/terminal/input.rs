//! Rune key and pointer events in vela-terminal's toolkit-neutral types, and
//! the terminal's own shortcuts, as GPUI's `terminal/input.rs` and the
//! `Terminal` key context in `terminal/view.rs` and `workspace.rs`.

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
    /// GPUI's action name, for the `[keys]` dev log.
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

/// GPUI's bindings in the `Terminal` context. macOS: Cmd+C/V/A, Cmd++/=,
/// Cmd+- and Cmd+0, Cmd+T/W and Cmd+Shift+]/[. Linux and Windows:
/// Ctrl+Shift+C/V/A, the font chords as GPUI encodes them (`ctrl-*` and
/// `ctrl-+` grow, `ctrl-_` shrinks, `ctrl-=` resets, which covers the Spanish
/// layout's Ctrl+Shift++/-/0 and the US `=` key), Ctrl+Shift+T/W and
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

/// The workspace's chords (`secondary-1`, `secondary-2`, `secondary-,` and
/// `secondary-s`), which GPUI dispatches from the enclosing `Workspace`
/// context even while the terminal has focus.
pub fn workspace_chord(event: &KeyEvent) -> bool {
    matches!(event.key, Key::Command('1' | '2' | ',' | 's'))
        && platform_chord(event.mods)
        && !event.mods.shift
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

/// The GPUI keystroke the same physical key produces.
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
    //! vela-terminal's key cases again, driven through Rune key events.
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

    fn send(event: KeyEvent, mode: TermMode) -> Option<Vec<u8>> {
        bytes(&event, mode, false)
    }

    #[test]
    fn plain_text_and_named_keys() {
        let none = TermMode::empty();
        assert_eq!(
            send(ev(Key::Text("é".into()), Mods::NONE), none).unwrap(),
            "é".as_bytes()
        );
        assert_eq!(send(ev(Key::Enter, Mods::NONE), none).unwrap(), b"\r");
        assert_eq!(send(ev(Key::Enter, Mods::SHIFT), none).unwrap(), b"\n");
        assert_eq!(send(ev(Key::Backspace, Mods::NONE), none).unwrap(), b"\x7f");
        assert_eq!(send(ev(Key::Tab, Mods::NONE), none).unwrap(), b"\t");
        assert_eq!(send(ev(Key::Tab, Mods::SHIFT), none).unwrap(), b"\x1b[Z");
        assert_eq!(send(ev(Key::Escape, Mods::NONE), none).unwrap(), b"\x1b");
        assert_eq!(
            send(ev(Key::Function(5), Mods::NONE), none).unwrap(),
            b"\x1b[15~"
        );
    }

    #[test]
    fn application_cursor_mode() {
        let app = TermMode::APP_CURSOR;
        let none = TermMode::empty();
        assert_eq!(send(ev(Key::Up, Mods::NONE), none).unwrap(), b"\x1b[A");
        assert_eq!(send(ev(Key::Up, Mods::NONE), app).unwrap(), b"\x1bOA");
        assert_eq!(send(ev(Key::Home, Mods::NONE), app).unwrap(), b"\x1bOH");
        assert_eq!(send(ev(Key::End, Mods::SHIFT), none).unwrap(), b"\x1b[1;2F");
    }

    #[test]
    fn ctrl_letters_and_symbols() {
        let none = TermMode::empty();
        for (c, code) in ('a'..='z').zip(1u8..) {
            assert_eq!(
                send(ev(Key::Command(c), ctrl()), none).unwrap(),
                [code],
                "ctrl-{c}"
            );
        }
        assert_eq!(send(ev(Key::Command('['), ctrl()), none).unwrap(), b"\x1b");
        assert_eq!(
            send(ev(Key::Text(" ".into()), ctrl()), none).unwrap(),
            b"\x00"
        );
        assert_eq!(send(ev(Key::Backspace, ctrl()), none).unwrap(), b"\x08");
        // Ctrl alone never types its text.
        assert_eq!(send(ev(Key::Text("ñ".into()), ctrl()), none), None);
    }

    #[test]
    fn alt_is_meta_and_altgr_still_types() {
        let none = TermMode::empty();
        if !cfg!(target_os = "macos") {
            for c in '!'..='~' {
                let got = send(ev(Key::Text(c.to_string()), Mods::ALT), none);
                assert_eq!(got, Some(format!("\x1b{c}").into_bytes()), "alt-{c}");
            }
        }
        assert_eq!(send(ev(Key::Up, Mods::ALT), none).unwrap(), b"\x1b[1;3A");
        let ctrl_alt = Mods {
            alt: true,
            ..ctrl()
        };
        assert_eq!(
            send(ev(Key::Text("@".into()), ctrl_alt), none).unwrap(),
            b"@"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn linux_shortcuts_match_gpui_bindings() {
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
