//! What Vela asks of AppKit itself.

use std::{
    cell::{Cell, RefCell},
    ffi::CString,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

use block2::RcBlock;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, class, define_class, extern_protocol, msg_send,
    rc::{Allocated, Retained},
    runtime::{AnyClass, AnyObject, NSObject, NSObjectProtocol, ProtocolObject},
};
use objc2_core_foundation::{CFRunLoop, CGPoint, CGRect, CGSize, kCFRunLoopDefaultMode};

use crate::files::share::{ANCHOR_SIZE, anchor};

/// `NSWindowStyleMaskTitled`.
const TITLED: usize = 1;

/// `NSSharingCollaborationModeCollaborate`, an `NSInteger`.
const COLLABORATE: isize = 1;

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

extern_protocol!(
    // SAFETY: AppKit's protocol of this name, which inherits from `NSObject`. All
    // its methods are optional, and `ShareDelegate` declares the one it has.
    #[allow(clippy::missing_safety_doc)] // Clippy misses the docs in this macro.
    unsafe trait NSSharingServicePickerDelegate: NSObjectProtocol {}
);

define_class!(
    /// Makes the share menu send a copy. Without it macOS offers to collaborate
    /// on a file, which first asks to move it to iCloud. Holds the restrictions
    /// for AppKit, or none before macOS 15.
    // SAFETY: `NSObject` has no subclassing requirements, and this class does not
    // implement `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Option<Retained<AnyObject>>]
    struct ShareDelegate;

    // Not in the protocol's block below: debug builds of objc2 panic there when
    // the system's protocol lacks the method, as it does before macOS 15.
    impl ShareDelegate {
        // SAFETY: AppKit declares it as taking the picker and returning a nullable
        // array, autoreleased, which `method_id` does. It only retains an object
        // made earlier, so nothing here can panic into AppKit.
        #[unsafe(method_id(sharingServicePickerCollaborationModeRestrictions:))]
        fn collaboration_mode_restrictions(
            &self,
            _picker: &AnyObject,
        ) -> Option<Retained<AnyObject>> {
            self.ivars().clone()
        }
    }

    unsafe impl NSObjectProtocol for ShareDelegate {}

    unsafe impl NSSharingServicePickerDelegate for ShareDelegate {}
);

impl ShareDelegate {
    fn new(main_thread: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(main_thread).set_ivars(no_collaboration());
        // SAFETY: `NSObject`'s `init`, with the type it declares.
        unsafe { msg_send![super(this), init] }
    }
}

/// An `NSArray` with the restriction that turns collaboration off. It gives no
/// reason, so the menu does not show that mode at all. `None` before macOS 15,
/// which has no such class.
fn no_collaboration() -> Option<Retained<AnyObject>> {
    let class = AnyClass::get(c"NSSharingCollaborationModeRestriction")?;
    // SAFETY: AppKit methods with the types they declare. `Retained` balances the
    // `alloc`, and the array keeps the restriction.
    unsafe {
        let restriction: Allocated<AnyObject> = msg_send![class, alloc];
        let restriction: Option<Retained<AnyObject>> =
            msg_send![restriction, initWithDisabledMode: COLLABORATE];
        msg_send![class!(NSArray), arrayWithObject: &*restriction?]
    }
}

/// An `NSSharingServicePicker` and its delegate, which the picker does not retain.
type Picker = (Retained<AnyObject>, Retained<ShareDelegate>);

thread_local! {
    /// The last share menu. AppKit doesn't say that it keeps the picker while its
    /// menu is open or the chosen service works, so Vela keeps it until the next
    /// one.
    static PICKER: RefCell<Option<Picker>> = const { RefCell::new(None) };
}

/// Opens the system's share menu for `items`, each with whether it is a folder,
/// at the point `at` of Vela's window, in points from its top left. Main thread
/// only.
///
/// It opens on the next turn of the main run loop, unless `wanted` says no by
/// then. Before macOS 13 it is a menu that runs a loop of its own until it
/// closes, and inside Rune's poll or event handler that would hold every frame
/// and re-enter Rune. Rune opens its own native menus this way too. The default
/// mode also makes it wait while another menu is open.
///
/// Apple asks for `showRelativeToRect` on mouse down, and this comes later.
/// `show_share_menu` is the only place to change if that turns out not to work.
pub fn share(
    items: Vec<(PathBuf, bool)>,
    at: (f32, f32),
    wanted: impl Fn() -> bool + 'static,
    failed: impl FnOnce() + 'static,
) {
    let open = Cell::new(Some(move || {
        if wanted() && !show_share_menu(&items, at) {
            failed();
        }
    }));
    let block = RcBlock::new(move || {
        if let Some(open) = open.take() {
            open();
        }
    });
    let Some(run_loop) = CFRunLoop::main() else {
        return;
    };
    // SAFETY: the mode is one of CoreFoundation's constants, and the call copies
    // the block. The block runs on this thread, which owns what it captures.
    unsafe {
        run_loop.perform_block(kCFRunLoopDefaultMode.map(|mode| mode as _), Some(&block));
    }
    run_loop.wake_up();
}

/// Returns whether AppKit was asked to show the menu.
fn show_share_menu(items: &[(PathBuf, bool)], at: (f32, f32)) -> bool {
    let Some(main_thread) = MainThreadMarker::new() else {
        return false;
    };
    // SAFETY: AppKit methods with the types they declare, on the main thread,
    // outside Rune's handlers. Null objects are checked. `Retained` balances the
    // `alloc`, and every other object is retained while it is used here.
    unsafe {
        let Some(window) = main_window() else {
            return false;
        };
        let view: Option<Retained<AnyObject>> = msg_send![&*window, contentView];
        let Some(view) = view else {
            return false;
        };
        let urls: Option<Retained<AnyObject>> = msg_send![class!(NSMutableArray), array];
        let Some(urls) = urls else {
            return false;
        };
        for (path, folder) in items {
            let Some(url) = file_url(path, *folder) else {
                return false;
            };
            let () = msg_send![&*urls, addObject: &*url];
        }
        let picker: Allocated<AnyObject> = msg_send![class!(NSSharingServicePicker), alloc];
        let picker: Option<Retained<AnyObject>> = msg_send![picker, initWithItems: &*urls];
        let Some(picker) = picker else {
            return false;
        };
        let delegate = ShareDelegate::new(main_thread);
        let protocol: &ProtocolObject<dyn NSSharingServicePickerDelegate> =
            ProtocolObject::from_ref(&*delegate);
        let () = msg_send![&*picker, setDelegate: protocol];
        let bounds: CGRect = msg_send![&*view, bounds];
        let flipped: bool = msg_send![&*view, isFlipped];
        let CGRect { origin, size } = bounds;
        let anchor = anchor(at, [origin.x, origin.y, size.width, size.height], flipped);
        let rect = CGRect::new(
            CGPoint::new(anchor.x, anchor.y),
            CGSize::new(ANCHOR_SIZE, ANCHOR_SIZE),
        );
        let previous = PICKER.replace(Some((picker.clone(), delegate)));
        let () = msg_send![
            &*picker,
            showRelativeToRect: rect,
            ofView: &*view,
            preferredEdge: anchor.edge
        ];
        drop(previous);
    }
    true
}

/// Vela's window: the key window, or else the visible one with a title bar.
/// Panels, such as an open file dialog, are not it.
///
/// # Safety
///
/// Main thread only.
unsafe fn main_window() -> Option<Retained<AnyObject>> {
    // SAFETY: plain AppKit getters with the types they declare. The caller is on
    // the main thread. Null objects are checked.
    unsafe {
        let is_main = |window: &AnyObject| {
            let style: usize = msg_send![window, styleMask];
            let visible: bool = msg_send![window, isVisible];
            let panel: bool = msg_send![window, isKindOfClass: class!(NSPanel)];
            style & TITLED != 0 && visible && !panel
        };
        let app: Option<Retained<AnyObject>> = msg_send![class!(NSApplication), sharedApplication];
        let app = app?;
        let key: Option<Retained<AnyObject>> = msg_send![&*app, keyWindow];
        if let Some(key) = key.filter(|window| is_main(window)) {
            return Some(key);
        }
        let windows: Option<Retained<AnyObject>> = msg_send![&*app, windows];
        let windows = windows?;
        let count: usize = msg_send![&*windows, count];
        (0..count).find_map(|index| {
            let window: Option<Retained<AnyObject>> = msg_send![&*windows, objectAtIndex: index];
            window.filter(|window| is_main(window))
        })
    }
}

/// The `NSURL` of a file, from the bytes of its path: a name need not be text.
fn file_url(path: &Path, folder: bool) -> Option<Retained<AnyObject>> {
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let base: Option<&AnyObject> = None;
    // SAFETY: the path is a C string that outlives the call, which copies it.
    unsafe {
        msg_send![
            class!(NSURL),
            fileURLWithFileSystemRepresentation: path.as_ptr(),
            isDirectory: folder,
            relativeToURL: base
        ]
    }
}
