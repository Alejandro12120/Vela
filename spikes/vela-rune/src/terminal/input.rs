//! Thin translation from Rune's key and pointer types to the GPUI-shaped
//! types vela-app's `keys.rs` and `mouse.rs` encode, so the escape-sequence
//! logic itself is the unchanged vela-app code.

use alacritty_terminal::term::TermMode;
use gpui::{Keystroke, Modifiers, MouseButton, NavigationDirection};
use rune::{Key, KeyEvent, Mods, PointerButton};

use super::keys;

/// Terminal shortcuts handled before the PTY sees the key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shortcut {
    Copy,
    Paste,
    SelectAll,
    Grow,
    Shrink,
    Reset,
}

/// Vela's terminal bindings (`crates/vela-app/src/terminal/view.rs` `bind_keys`).
/// Linux and Windows: Ctrl+Shift+C/V/A, and the font chords as GPUI encodes
/// them, including the Spanish layout (`ctrl-*`, `ctrl-_`, `ctrl-=`) and the US
/// `=` key (`ctrl-+`). macOS: Cmd+C/V/A/+/-/0/=.
pub fn shortcut(event: &KeyEvent) -> Option<Shortcut> {
    let Key::Command(c) = event.key else {
        return None;
    };
    let m = event.mods;
    if cfg!(target_os = "macos") {
        if m.ctrl || m.alt {
            return None;
        }
        return match c {
            'c' => Some(Shortcut::Copy),
            'v' => Some(Shortcut::Paste),
            'a' => Some(Shortcut::SelectAll),
            '+' | '=' => Some(Shortcut::Grow),
            '-' => Some(Shortcut::Shrink),
            '0' => Some(Shortcut::Reset),
            _ => None,
        };
    }
    if !m.ctrl || m.alt || m.logo {
        return None;
    }
    match (c, m.shift) {
        ('c', true) => Some(Shortcut::Copy),
        ('v', true) => Some(Shortcut::Paste),
        ('a', true) => Some(Shortcut::SelectAll),
        ('*' | '+', _) => Some(Shortcut::Grow),
        ('_', _) => Some(Shortcut::Shrink),
        ('=', _) => Some(Shortcut::Reset),
        _ => None,
    }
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

/// The GPUI keystroke the same physical key would have produced.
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

/// The bytes a key sends to the PTY: vela-app's escape encoding first, then
/// the typed text. Ctrl or Super chords that encode to nothing send nothing.
pub fn bytes(event: &KeyEvent, mode: TermMode, option_as_meta: bool) -> Option<Vec<u8>> {
    let stroke = keystroke(event)?;
    if let Some(esc) = keys::to_esc_str(&stroke, mode, option_as_meta) {
        return Some(esc.as_bytes().to_vec());
    }
    let m = event.mods;
    match &event.key {
        // Ctrl+Alt types text on AltGr layouts; Ctrl alone is a chord.
        Key::Text(text) if !(m.ctrl && !m.alt) && !stroke.modifiers.platform => {
            Some(text.as_bytes().to_vec())
        }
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
    //! The keys.rs cases again, driven through Rune key events.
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
        assert_eq!(
            send(ev(Key::Text("🖖🏻".into()), Mods::NONE), none).unwrap(),
            "🖖🏻".as_bytes()
        );
        assert_eq!(send(ev(Key::Enter, Mods::NONE), none).unwrap(), b"\r");
        assert_eq!(send(ev(Key::Enter, Mods::SHIFT), none).unwrap(), b"\n");
        assert_eq!(send(ev(Key::Backspace, Mods::NONE), none).unwrap(), b"\x7f");
        assert_eq!(send(ev(Key::Tab, Mods::SHIFT), none).unwrap(), b"\x1b[Z");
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
            let shifted = Mods {
                shift: true,
                ..ctrl()
            };
            assert_eq!(
                send(ev(Key::Command(c), shifted), none).unwrap(),
                [code],
                "ctrl-shift-{c}"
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
    fn alt_is_meta_and_ctrl_alt() {
        let none = TermMode::empty();
        // Alt+Space is the window-menu chord off macOS, so it starts at '!'.
        for c in '!'..='~' {
            let got = send(ev(Key::Text(c.to_string()), Mods::ALT), none);
            if !cfg!(target_os = "macos") {
                assert_eq!(got, Some(format!("\x1b{c}").into_bytes()), "alt-{c}");
            }
        }
        let ctrl_alt = Mods {
            alt: true,
            ..ctrl()
        };
        if !cfg!(target_os = "macos") {
            assert_eq!(
                send(ev(Key::Command('c'), ctrl_alt), none).unwrap(),
                b"\x1b\x03"
            );
        }
        assert_eq!(send(ev(Key::Up, Mods::ALT), none).unwrap(), b"\x1b[1;3A");
    }

    #[test]
    fn altgr_text_still_types() {
        let ctrl_alt = Mods {
            alt: true,
            ..ctrl()
        };
        assert_eq!(
            send(ev(Key::Text("@".into()), ctrl_alt), TermMode::empty()).unwrap(),
            b"@"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn linux_shortcuts_match_vela_bindings() {
        let ctrl_shift = Mods {
            shift: true,
            ..ctrl()
        };
        let s = |c, m| shortcut(&ev(Key::Command(c), m));
        assert_eq!(s('c', ctrl_shift), Some(Shortcut::Copy));
        assert_eq!(s('v', ctrl_shift), Some(Shortcut::Paste));
        assert_eq!(s('a', ctrl_shift), Some(Shortcut::SelectAll));
        // Ctrl+C/V/A reach the shell.
        assert_eq!(s('c', ctrl()), None);
        assert_eq!(s('v', ctrl()), None);
        // Spanish layout: Ctrl+Shift+'+' types '*', Ctrl+Shift+'-' '_', Ctrl+Shift+0 '='.
        assert_eq!(s('*', ctrl_shift), Some(Shortcut::Grow));
        assert_eq!(s('_', ctrl_shift), Some(Shortcut::Shrink));
        assert_eq!(s('=', ctrl_shift), Some(Shortcut::Reset));
        // US layout: Ctrl+Shift+'=' types '+'.
        assert_eq!(s('+', ctrl_shift), Some(Shortcut::Grow));
        // Unshifted Ctrl+'-' and Ctrl+0 are not bound.
        assert_eq!(s('-', ctrl()), None);
        assert_eq!(s('0', ctrl()), None);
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
