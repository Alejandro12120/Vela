//! What Vela asks of AppKit itself.

use objc2::{class, msg_send, runtime::AnyObject};

/// `NSWindowStyleMaskTitled`.
const TITLED: usize = 1;

/// Keeps the window's shadow outside a transparent window. With the clear
/// background that Rune gives it, macOS takes the shadow from what is drawn and
/// shows it through the glass, which dims the desktop and doubles lines and
/// text. An almost clear one gives the shadow of the whole window. Rune sets
/// its own again whenever glass is turned on, so this is called often; it only
/// changes a window that needs it. Main thread only.
pub fn keep_shadow_outside() {
    // SAFETY: plain AppKit getters and setters with the types they declare, on
    // the main thread, where Rune polls the app. Null objects are checked.
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        if app.is_null() {
            return;
        }
        let windows: *mut AnyObject = msg_send![app, windows];
        if windows.is_null() {
            return;
        }
        let count: usize = msg_send![windows, count];
        for index in 0..count {
            let window: *mut AnyObject = msg_send![windows, objectAtIndex: index];
            let style: usize = msg_send![window, styleMask];
            let opaque: bool = msg_send![window, isOpaque];
            if style & TITLED == 0 || opaque {
                continue;
            }
            let color: *mut AnyObject = msg_send![window, backgroundColor];
            if color.is_null() {
                continue;
            }
            let alpha: f64 = msg_send![color, alphaComponent];
            if alpha != 0. {
                continue;
            }
            let color: *mut AnyObject = msg_send![
                class!(NSColor),
                colorWithSRGBRed: 0f64,
                green: 0f64,
                blue: 0f64,
                alpha: 0.0001f64
            ];
            let () = msg_send![window, setBackgroundColor: color];
            let () = msg_send![window, invalidateShadow];
        }
    }
}
