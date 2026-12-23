//! The dialog: a 448 px panel with 16 px padding and 12 px gaps on the raised
//! surface, a medium 16 px title with an optional 18 px lead icon, over a faded
//! overlay. The panel rises 6 px. A dialog that takes another's place in the same
//! overlay replaces it at once.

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
    let panel = panel(
        key,
        title,
        lead,
        body,
        footer,
        WIDTH,
        t,
        dismiss_on_backdrop,
        dismiss,
    );
    backdrop(key, panel, t)
}

/// The dialog's panel, at most `width` wide.
#[allow(clippy::too_many_arguments)]
pub fn panel<S: 'static>(
    key: &'static str,
    title: &str,
    lead: Lead,
    body: El,
    footer: El,
    width: f32,
    t: &Theme,
    dismiss_on_backdrop: bool,
    dismiss: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    col()
        .key(key)
        .child_exit(Transition::none())
        .role("dialog")
        .label(title)
        .modal_tx(dismiss_on_backdrop, dismiss)
        .w_full()
        .max_w(width)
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
                .child_exit(Transition::none())
                .gap(8.)
                .items_center()
                .children(lead.map(|(name, color)| sized(name, 18.).key("lead").color(color)))
                .child(
                    text(title)
                        .key("text")
                        .font(type_::TITLE)
                        .color(t.text)
                        .shrink()
                        .truncate(),
                ),
        )
        // The body gives way first when the window is short, so a scrolling
        // body keeps the title and footer in view.
        .child(
            col()
                .key(format!("{key}/body"))
                .child_exit(Transition::none())
                .shrink()
                .min_h(0.)
                .child(body),
        )
        .child(footer.key(format!("{key}/footer")))
}

/// Carries the fill that dims the window, `parent`, up over the title bar.
/// Overlays start below it, so that nothing else is under the traffic lights.
pub fn over_titlebar(parent: El, t: &Theme) -> El {
    parent.children((t.titlebar > 0.).then(|| {
        el().key("over-titlebar")
            .absolute(0., -t.titlebar)
            .w_full()
            .h(t.titlebar)
            .fill(t.overlay)
            .inert()
            .a11y_hidden()
    }))
}

/// The faded overlay over the window, with `panel` centred on it. Dialogs that
/// share the part of `key` before its slash share the overlay, so it stays while
/// one follows another.
pub fn backdrop(key: &str, panel: El, t: &Theme) -> El {
    let family = key.split('/').next().unwrap_or(key);
    let overlay = el()
        .key(format!("{family}/backdrop"))
        .absolute(0., 0.)
        .w_full()
        .h_full()
        .padding(16.)
        .center()
        .fill(t.overlay);
    let overlay = over_titlebar(overlay, t).child(motion::lift(panel, 6., motion::BASE));
    motion::dim(overlay, t.still)
}

/// The scrolling dialog body: a 12 px gutter on the right for a 4 px indicator,
/// which shows while the body overflows, with 12 px fades over the edges that
/// hide content, and 16 px under the last section. `scroll` is what `on_scroll`
/// last reported: the offset, the overflow and the viewport height.
pub fn scroll_body<S: 'static>(
    key: &'static str,
    body: El,
    scroll: [f32; 3],
    t: &Theme,
    on_scroll: impl Fn(&mut S, [f32; 3]) + 'static,
) -> El {
    let scroller = col()
        .key(key)
        .shrink()
        .min_h(0.)
        .pr(12.)
        .scroll(rune::ScrollSpec::default())
        .on_scroll_offset_state(move |s: &mut S, pos: rune::ScrollPos, _: &mut Tx| {
            on_scroll(s, [pos.offset[1], pos.max[1], pos.viewport[1]]);
        })
        .child(
            col()
                .key(format!("{key}/content"))
                .child_exit(Transition::none())
                .w_full()
                .pb(16.)
                .child(body),
        );
    let mut region = col().w_full().shrink().min_h(0.).child(scroller);
    let [offset, overflow, height] = scroll;
    if overflow > 0. && height > 0. {
        let offset = offset.clamp(0., overflow);
        let clear = Theme::fade(t.raised, 0.);
        let fade = 12f32.min(height / 2.);
        // The fades go first so the bar draws over them.
        let mut indicator = el()
            .key(format!("{key}/indicator"))
            .absolute(0., 0.)
            .w_full()
            .h_full()
            .inert()
            .a11y_hidden();
        if offset > 0. {
            indicator = indicator.child(
                el().key("top")
                    .absolute(0., 0.)
                    .w_full()
                    .h(fade)
                    .gradient(t.raised, clear),
            );
        }
        if offset < overflow {
            indicator = indicator.child(
                el().key("bottom")
                    .absolute(0., height - fade)
                    .w_full()
                    .h(fade)
                    .gradient(clear, t.raised),
            );
        }
        indicator = indicator.children(scroll_bar(scroll, t));
        region = region.child(indicator);
    }
    region
}

/// The footer row: actions packed at the end, 8 px apart.
pub fn footer() -> El {
    row().gap(8.).justify_end().items_center()
}

/// The scroll indicator: a 4 px bar at the right edge while the content
/// overflows. `scroll` is the offset, the overflow and the viewport height.
pub fn scroll_bar(scroll: [f32; 3], t: &Theme) -> Option<El> {
    let [offset, overflow, height] = scroll;
    if overflow <= 0. || height <= 0. {
        return None;
    }
    let thumb = (height * (height / (height + overflow))).clamp(20f32.min(height), height);
    let top = (height - thumb) * (offset.clamp(0., overflow) / overflow);
    Some(
        el().key("bar")
            .pin(None, Some(0.), Some(0.), Some(0.))
            .w(4.)
            .inert()
            .a11y_hidden()
            .radius(2.)
            .fill(t.selection)
            .child(
                el().absolute(0., top)
                    .w(4.)
                    .h(thumb)
                    .radius(2.)
                    .fill(t.secondary_text),
            ),
    )
}
