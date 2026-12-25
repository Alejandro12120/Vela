//! Share… in the file menu: the system's share menu for a selection. Only
//! macOS has one (`crate::macos::share`). `finder` prepares the files.

use std::{path::PathBuf, sync::Arc};

use super::finder::Request;

/// Whether the file menu offers Share….
pub const OFFERED: bool = cfg!(target_os = "macos");

/// Opens the share menu for `items`, each with whether it is a folder, at the
/// point `at` of the window. Does nothing if `request` was cancelled by the time
/// it can open. `failed` runs when it couldn't.
pub fn open(
    items: Vec<(PathBuf, bool)>,
    at: (f32, f32),
    request: Arc<Request>,
    failed: impl FnOnce() + 'static,
) {
    #[cfg(test)]
    tests::OPENED.with_borrow_mut(|opened| {
        opened.push(tests::Opened {
            items,
            at,
            request,
            failed: Box::new(failed),
        });
    });
    #[cfg(all(target_os = "macos", not(test)))]
    crate::macos::share(items, at, move || !request.cancelled(), failed);
    #[cfg(not(any(target_os = "macos", test)))]
    drop((items, at, request, failed));
}

/// Where the share menu points in the window's content view, in that view's own
/// coordinates.
#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
    pub x: f64,
    pub y: f64,
    /// The side the menu opens on, as an `NSRectEdge`: the one that is lower on
    /// the screen, as for the file menu.
    pub edge: usize,
}

/// The anchor's width and height. AppKit takes an empty rectangle as the whole
/// view.
#[cfg(any(target_os = "macos", test))]
pub const ANCHOR_SIZE: f64 = 1.;

/// Converts a point of the window, in points from its top left as Rune gives
/// them, to a content view with these `bounds` (x, y, width, height). A point
/// outside, as after the window shrank, moves to the nearest one inside.
#[cfg(any(target_os = "macos", test))]
pub fn anchor(at: (f32, f32), bounds: [f64; 4], flipped: bool) -> Anchor {
    /// `NSMinYEdge` and `NSMaxYEdge`.
    const MIN_Y: usize = 1;
    const MAX_Y: usize = 3;
    let [left, top, width, height] = bounds;
    let inside = |value: f32, length: f64| f64::from(value).min(length - ANCHOR_SIZE).max(0.);
    let (x, down) = (inside(at.0, width), inside(at.1, height));
    Anchor {
        x: left + x,
        y: if flipped {
            top + down
        } else {
            top + (height - ANCHOR_SIZE - down).max(0.)
        },
        edge: if flipped { MAX_Y } else { MIN_Y },
    }
}

#[cfg(test)]
pub mod tests {
    use std::cell::RefCell;

    use super::*;

    /// A share menu that would have opened.
    // The tests that read it need `sftp-server`, so they only run on Unix.
    #[cfg_attr(not(unix), allow(dead_code))]
    pub struct Opened {
        pub items: Vec<(PathBuf, bool)>,
        pub at: (f32, f32),
        pub request: Arc<Request>,
        pub failed: Box<dyn FnOnce()>,
    }

    thread_local! {
        /// What this test shared, in place of the system's menu.
        pub static OPENED: RefCell<Vec<Opened>> = const { RefCell::new(Vec::new()) };
    }

    #[test]
    fn the_anchor_follows_the_view_and_stays_inside_it() {
        let view = [0., 0., 800., 600.];
        let at = |point, bounds, flipped| {
            let Anchor { x, y, edge } = anchor(point, bounds, flipped);
            (x, y, edge)
        };
        // Rune's view has its origin at the top left, as Rune's points do.
        assert_eq!(at((200., 130.), view, true), (200., 130., 3));
        // From the bottom left, the same pixel.
        assert_eq!(at((200., 130.), view, false), (200., 469., 1));
        for flipped in [true, false] {
            let bottom = if flipped { 599. } else { 0. };
            assert_eq!(at((900., 700.), view, flipped).0, 799.);
            assert_eq!(at((900., 700.), view, flipped).1, bottom);
            assert_eq!(at((-5., -5.), view, flipped).0, 0.);
            assert_eq!(at((-5., -5.), view, flipped).1, 599. - bottom);
            // A view with no size.
            let empty = at((9., 9.), [0.; 4], flipped);
            assert_eq!((empty.0, empty.1), (0., 0.));
        }
        // Bounds that don't start at zero.
        assert_eq!(at((10., 20.), [5., 7., 100., 100.], true), (15., 27., 3));
    }
}
