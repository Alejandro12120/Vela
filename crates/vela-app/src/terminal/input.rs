//! GPUI input events in vela-terminal's toolkit-neutral types.

use vela_terminal::input::{Keystroke, Modifiers, MouseButton, NavigationDirection};

pub(super) fn keystroke(keystroke: &gpui::Keystroke) -> Keystroke {
    Keystroke {
        modifiers: modifiers(keystroke.modifiers),
        key: keystroke.key.clone(),
        key_char: keystroke.key_char.clone(),
    }
}

pub(super) fn modifiers(modifiers: gpui::Modifiers) -> Modifiers {
    Modifiers {
        control: modifiers.control,
        alt: modifiers.alt,
        shift: modifiers.shift,
        platform: modifiers.platform,
        function: modifiers.function,
    }
}

pub(super) fn button(button: gpui::MouseButton) -> MouseButton {
    match button {
        gpui::MouseButton::Left => MouseButton::Left,
        gpui::MouseButton::Right => MouseButton::Right,
        gpui::MouseButton::Middle => MouseButton::Middle,
        gpui::MouseButton::Navigate(gpui::NavigationDirection::Back) => {
            MouseButton::Navigate(NavigationDirection::Back)
        }
        gpui::MouseButton::Navigate(gpui::NavigationDirection::Forward) => {
            MouseButton::Navigate(NavigationDirection::Forward)
        }
    }
}

/// GPUI's Keystroke erases the numeric keypad and left/right modifier bits.
/// The current AppKit event still contains both while dispatching a key down.
#[cfg(target_os = "macos")]
pub(super) fn native_key() -> Option<(u16, usize)> {
    use objc2::{class, msg_send, runtime::AnyObject};

    // SAFETY: Called on the GPUI main thread while dispatching input.
    // The returned event is borrowed from NSApplication for this call only.
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let event: *mut AnyObject = msg_send![app, currentEvent];
        if event.is_null() {
            return None;
        }
        let kind: usize = msg_send![event, type];
        if kind != 10 {
            // NSEventTypeKeyDown
            return None;
        }
        Some((msg_send![event, keyCode], msg_send![event, modifierFlags]))
    }
}

#[cfg(not(target_os = "macos"))]
pub(super) fn native_key() -> Option<(u16, usize)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_gpui_input_field_by_field() {
        let gpui_key = gpui::Keystroke::parse("ctrl-shift-a").unwrap();
        let key = keystroke(&gpui_key);
        assert_eq!(key.key, "a");
        assert!(key.modifiers.control && key.modifiers.shift && !key.modifiers.alt);
        assert_eq!(button(gpui::MouseButton::Middle), MouseButton::Middle);
        assert_eq!(
            button(gpui::MouseButton::Navigate(gpui::NavigationDirection::Back)),
            MouseButton::Navigate(NavigationDirection::Back)
        );
    }
}
