//! GPUI's dialog (`components/modal.rs`): a 448 px panel with 16 px padding
//! and 12 px gaps on the raised surface, a medium 16 px title with an
//! optional 18 px lead icon, over a faded overlay. The panel rises 6 px.

use rune::{Color, El, Transition, Tx, col, el, row, text};

use super::motion;
use crate::{
    icons::{IconName, sized},
    theme::{Theme, type_},
};

pub const WIDTH: f32 = 448.;

pub type Lead = Option<(IconName, Color)>;

#[allow(clippy::too_many_arguments)]
pub fn overlay<S: 'static>(
    key: &'static str,
    title: &str,
    lead: Lead,
    body: El,
    footer: El,
    t: &Theme,
    dismiss_on_backdrop: bool,
    dismiss: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let panel = col()
        .key(key)
        .role("dialog")
        .label(title)
        .modal_tx(dismiss_on_backdrop, dismiss)
        .w_full()
        .max_w(WIDTH)
        .max_h_full()
        .min_h(0.)
        .gap(12.)
        .padding(16.)
        .radius(8.)
        .border(1., t.border)
        .fill(t.raised)
        .shadow(4., 16., t.overlay)
        .child(
            row()
                .key(format!("{key}/title"))
                .gap(8.)
                .items_center()
                .children(lead.map(|(name, color)| sized(name, 18.).color(color)))
                .child(
                    text(title)
                        .font(type_::TITLE)
                        .color(t.text)
                        .shrink()
                        .truncate(),
                ),
        )
        // The body gives way first when the window is short, so a scrolling
        // body keeps the title and footer in view (GPUI's `min_h_0` scroller).
        .child(
            col()
                .key(format!("{key}/body"))
                .shrink()
                .min_h(0.)
                .child(body),
        )
        .child(footer);
    el().key(format!("{key}/backdrop"))
        .absolute(0., 0.)
        .w_full()
        .h_full()
        .padding(16.)
        .center()
        .fill(t.overlay)
        .transition(Transition::opacity())
        .child(motion::appear(panel, 6.))
}

/// The footer row: actions packed at the end, 8 px apart.
pub fn footer() -> El {
    row().gap(8.).justify_end().items_center()
}

/// GPUI's scroll indicator: a 4 px bar at the right edge while the content
/// overflows. `scroll` is the offset, the overflow and the viewport height.
pub fn scroll_bar(scroll: [f32; 3], t: &Theme) -> Option<El> {
    let [offset, overflow, height] = scroll;
    if overflow <= 0. || height <= 0. {
        return None;
    }
    let thumb = (height * (height / (height + overflow))).clamp(20f32.min(height), height);
    let top = (height - thumb) * (offset.clamp(0., overflow) / overflow);
    Some(
        el().pin(None, Some(0.), Some(0.), Some(0.))
            .w(4.)
            .inert()
            .a11y_hidden()
            .fill(t.selection)
            .child(el().absolute(0., top).w(4.).h(thumb).fill(t.secondary_text)),
    )
}
