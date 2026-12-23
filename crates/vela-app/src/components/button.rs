//! Buttons: a 30 px shell with a 6 px radius and medium 13 px text, drawn as
//! filled pills. Nothing draws a coloured border: rest, hover and pressed are
//! neutral tints of the text colour, a selected button is raised like the
//! Files/Terminal pill, and primary and destructive actions keep their semantic
//! fills. Keyboard focus draws an accent ring just outside the pill, after Tab
//! only.

use rune::{Color, El, Transition, row, text};

use crate::{
    icons::{IconName, icon, sized},
    theme::{Theme, type_},
};

/// Height of a header button, and the width of one with only an icon.
pub const HEADER_HEIGHT: f32 = 26.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    Primary,
    Secondary,
    Selected,
}

fn text_color(variant: Variant, t: &Theme) -> Color {
    match variant {
        Variant::Primary => t.primary_text,
        Variant::Secondary | Variant::Selected => t.text,
    }
}

/// The neutral pill fills at rest, under the pointer and pressed: the text
/// colour at 6, 10 and 16 %, so they read on every surface, glass included.
pub fn neutral(t: &Theme) -> (Color, Color, Color) {
    (
        Theme::fade(t.text, 0.06),
        Theme::fade(t.text, 0.10),
        Theme::fade(t.text, 0.16),
    )
}

/// The keyboard focus indicator for buttons: a 2 px accent ring 1 px
/// outside the pill (CSS `outline: 2px; outline-offset: 1px` on
/// `:focus-visible`). It never touches the fill, so it reads as focus and
/// not as a border, on neutral, raised, primary and danger fills alike.
pub fn focus(el: El, t: &Theme) -> El {
    el.focus_ring(2., 1., t.accent)
}

/// The selected or checked state, as the selected Files/Terminal pill: the
/// raised surface, a 1 px control-border edge and a soft shadow.
pub fn raised(el: El, t: &Theme) -> El {
    el.fill(t.raised)
        .border(1., t.control_border)
        .shadow(1., 2., Theme::fade(t.overlay, 0.5))
}

/// A filled pill: neutral at rest, or raised when `selected`. The 1 px border
/// stays transparent so its size matches a bordered control.
pub fn pill(el: El, selected: bool, t: &Theme) -> El {
    let el = focus(el.border(1., Color::TRANSPARENT), t);
    if selected {
        raised(el, t)
    } else {
        let (rest, hover, press) = neutral(t);
        el.fill(rest).hover_fill(hover).press_fill(press)
    }
}

/// A control with no fill at rest (toolbar icons, disclosures, text actions):
/// neutral hover and press tints and the focus ring.
pub fn ghost(el: El, t: &Theme) -> El {
    let (_, hover, press) = neutral(t);
    focus(el.hover_fill(hover).press_fill(press), t)
}

/// The pill styles as builder methods, for controls built in a chain.
pub trait ButtonStyle {
    /// See [`ghost`].
    fn ghost_button(self, t: &Theme) -> El;
    /// See [`focus`].
    fn button_focus(self, t: &Theme) -> El;
}

impl ButtonStyle for El {
    fn ghost_button(self, t: &Theme) -> El {
        ghost(self, t)
    }

    fn button_focus(self, t: &Theme) -> El {
        focus(self, t)
    }
}

/// The shared shell for every variant.
pub fn shell(key: impl Into<String>, variant: Variant, t: &Theme) -> El {
    let base = row()
        .key(key.into())
        .child_exit(Transition::none())
        .role("button")
        .focusable(true)
        .h(30.)
        .px(8.)
        .items_center()
        .justify_center()
        .radius(6.);
    match variant {
        Variant::Primary => focus(base.border(1., Color::TRANSPARENT), t)
            .fill(t.primary)
            .hover_fill(t.primary_hover)
            .press_fill(t.primary_hover),
        Variant::Secondary => pill(base, false, t),
        Variant::Selected => pill(base, true, t),
    }
}

pub fn button(key: impl Into<String>, label: &str, variant: Variant, t: &Theme) -> El {
    shell(key, variant, t).label(label).child(
        text(label)
            .key("label")
            .font(type_::BODY_MEDIUM)
            .color(text_color(variant, t))
            .a11y_hidden(),
    )
}

/// The button that confirms something destructive: filled with danger.
pub fn danger(key: impl Into<String>, label: &str, t: &Theme) -> El {
    let mut danger = *t;
    danger.primary = t.danger;
    danger.primary_hover = Theme::fade(t.danger, 0.86);
    button(key, label, Variant::Primary, &danger)
}

/// A button holding only an icon; `label` names it for assistive technology.
pub fn icon_button(
    key: impl Into<String>,
    label: &str,
    name: IconName,
    variant: Variant,
    t: &Theme,
) -> El {
    shell(key, variant, t)
        .label(label)
        .child(icon(name).color(text_color(variant, t)))
}

/// A leading icon and a text label, 6 px apart. `tone` recolours both, for
/// example the danger colour.
pub fn icon_text_button(
    key: impl Into<String>,
    name: IconName,
    label: &str,
    variant: Variant,
    tone: Option<Color>,
    t: &Theme,
) -> El {
    let color = tone.unwrap_or_else(|| text_color(variant, t));
    shell(key, variant, t)
        .gap(6.)
        .label(label)
        .child(icon(name).key("icon").color(color))
        .child(
            text(label)
                .key("label")
                .font(type_::BODY_MEDIUM)
                .color(color)
                .a11y_hidden(),
        )
}

/// A 26 px header button. Its width springs when its label or badge changes,
/// while the new content is laid out at its final width at once, so the content
/// is cut at the button's edge. The clip is on a row inside the button: on the
/// button itself it would also cut the focus ring.
pub fn header(
    key: impl Into<String>,
    variant: Variant,
    content: impl IntoIterator<Item = El>,
    t: &Theme,
) -> El {
    shell(key, variant, t).h(HEADER_HEIGHT).px(0.).child(
        row()
            .key("content")
            .h_full()
            .items_center()
            .px(4.)
            .gap(6.)
            .clip_rounded(5.)
            .children(content),
    )
}

/// The icon and label of a header button.
pub fn header_label(name: IconName, label: &str, variant: Variant, t: &Theme) -> [El; 2] {
    let color = text_color(variant, t);
    [
        icon(name).key("icon").color(color),
        text(label)
            .key("label")
            .font(type_::BODY_MEDIUM)
            .color(color)
            .a11y_hidden(),
    ]
}

/// A 24 px button with 12 px text for dense settings rows.
pub fn small_button(key: impl Into<String>, label: &str, variant: Variant, t: &Theme) -> El {
    shell(key, variant, t)
        .h(24.)
        .px(9.)
        .label(label)
        .child(small_text(label, variant, t))
}

/// [`small_button`] with a leading 16 px icon.
pub fn small_icon_text_button(
    key: impl Into<String>,
    name: IconName,
    label: &str,
    variant: Variant,
    t: &Theme,
) -> El {
    shell(key, variant, t)
        .h(24.)
        .px(9.)
        .gap(6.)
        .label(label)
        .child(icon(name).color(text_color(variant, t)))
        .child(small_text(label, variant, t))
}

fn small_text(label: &str, variant: Variant, t: &Theme) -> El {
    text(label)
        .key("label")
        .font(type_::META_MEDIUM)
        .color(text_color(variant, t))
        .a11y_hidden()
}

/// A borderless 28 px icon control for dialog headers: the 16 px icon is
/// secondary text that turns primary on hover.
pub fn ghost_icon_button(key: impl Into<String>, label: &str, name: IconName, t: &Theme) -> El {
    ghost(
        row()
            .key(key.into())
            .role("button")
            .label(label)
            .focusable(true)
            .size(28., 28.)
            .items_center()
            .justify_center()
            .radius(6.)
            .hover_group(),
        t,
    )
    .child(sized(name, 16.).color(t.secondary_text).group_color(t.text))
}

/// A borderless 18 px control for compact tab strips, with a 12 px icon.
pub fn tab_icon_button(key: impl Into<String>, label: &str, name: IconName, t: &Theme) -> El {
    compact(key, label, t).child(sized(name, 12.).color(t.secondary_text).group_color(t.text))
}

/// The 18 px × that removes a tag, with a 16 px glyph in the text colour.
pub fn tag_remove_button(key: impl Into<String>, label: &str, t: &Theme) -> El {
    compact(key, label, t).child(icon(IconName::Close).color(t.text))
}

fn compact(key: impl Into<String>, label: &str, t: &Theme) -> El {
    ghost(
        row()
            .key(key.into())
            .role("button")
            .label(label)
            .focusable(true)
            .size(18., 18.)
            .items_center()
            .justify_center()
            .radius(4.)
            .hover_group(),
        t,
    )
}
