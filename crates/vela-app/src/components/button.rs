use gpui::{
    App, ClickEvent, Div, ElementId, FontWeight, Rgba, SharedString, Stateful, Window, div,
    prelude::*, px,
};

use crate::{
    icons::{IconName, icon},
    theme::Theme,
};

#[derive(Clone, Copy)]
pub enum Variant {
    Primary,
    Secondary,
    Selected,
}

pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    variant: Variant,
    theme: Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    shell(id, variant, theme, on_click).child(label.into())
}

/// A button holding only an icon. `aria_label` names it for assistive technology.
pub fn icon_button(
    id: impl Into<ElementId>,
    aria_label: impl Into<SharedString>,
    name: IconName,
    variant: Variant,
    theme: Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    shell(id, variant, theme, on_click)
        .aria_label(aria_label)
        .child(icon(name).text_color(text_color(variant, theme)))
}

/// A button with a leading icon and a text label. `tone` overrides the colour
/// of the icon, for example the danger colour.
pub fn icon_text_button(
    id: impl Into<ElementId>,
    name: IconName,
    label: impl IntoElement,
    variant: Variant,
    tone: Option<Rgba>,
    theme: Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    shell(id, variant, theme, on_click)
        .gap(px(6.))
        .child(icon(name).text_color(tone.unwrap_or_else(|| text_color(variant, theme))))
        .child(label)
        .when_some(tone, |button, tone| button.text_color(tone))
}

/// A 24 px, 12 px-text button for dense settings rows.
#[allow(dead_code)]
pub fn small_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    variant: Variant,
    theme: Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    button(id, label, variant, theme, on_click)
        .h(px(24.))
        .px(px(9.))
        .text_size(px(12.))
}

/// A 24 px icon button for dense settings rows.
#[allow(dead_code)]
pub fn small_icon_button(
    id: impl Into<ElementId>,
    aria_label: impl Into<SharedString>,
    name: IconName,
    variant: Variant,
    theme: Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    icon_button(id, aria_label, name, variant, theme, on_click)
        .h(px(24.))
        .w(px(24.))
        .px(px(0.))
}

/// A borderless 18 px control for compact tab strips.
pub fn tab_icon_button(
    id: impl Into<ElementId>,
    label: &'static str,
    tooltip: impl Into<SharedString>,
    name: IconName,
    theme: Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let tooltip: SharedString = tooltip.into();
    div()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label)
        .tab_index(0)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(18.))
        .rounded(px(4.))
        .text_color(theme.secondary_text)
        .cursor_pointer()
        .hover(move |style| style.bg(theme.text.opacity(0.10)).text_color(theme.text))
        .active(move |style| style.bg(theme.text.opacity(0.16)))
        .focus(move |style| style.bg(theme.selection))
        .tooltip(crate::context_menu::tooltip(tooltip))
        .on_click(on_click)
        .child(icon(name).size(px(12.)).text_color(theme.secondary_text))
}

/// A borderless 28 px icon control for dialog headers. The 16 px icon is
/// secondary text that turns primary on hover, and keyboard focus draws the
/// accent ring.
pub fn ghost_icon_button(
    id: impl Into<ElementId>,
    aria_label: impl Into<SharedString>,
    name: IconName,
    theme: Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let id = id.into();
    let group = SharedString::from(format!("ghost-icon-{id}"));
    div()
        .id(id)
        .group(group.clone())
        .role(gpui::Role::Button)
        .aria_label(aria_label)
        .tab_index(0)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(28.))
        .rounded(px(6.))
        .border_1()
        .border_color(gpui::transparent_black())
        .cursor_pointer()
        .hover(move |style| style.bg(theme.hover))
        .active(move |style| style.bg(theme.selection))
        .focus_visible(move |style| style.border_color(theme.accent))
        .on_click(on_click)
        .child(
            icon(name)
                .size(px(16.))
                .text_color(theme.secondary_text)
                .group_hover(group, move |style| style.text_color(theme.text)),
        )
}

/// A 24 px icon-and-text button for dense settings rows.
#[allow(dead_code)]
pub fn small_icon_text_button(
    id: impl Into<ElementId>,
    name: IconName,
    label: impl Into<SharedString>,
    variant: Variant,
    theme: Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    icon_text_button(id, name, label.into(), variant, None, theme, on_click)
        .h(px(24.))
        .px(px(9.))
        .text_size(px(12.))
}

fn text_color(variant: Variant, theme: Theme) -> Rgba {
    match variant {
        Variant::Primary => theme.primary_text,
        Variant::Secondary | Variant::Selected => theme.text,
    }
}

fn shell(
    id: impl Into<ElementId>,
    variant: Variant,
    theme: Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let (bg, text, border, hover) = match variant {
        Variant::Primary => (
            theme.primary,
            theme.primary_text,
            theme.primary,
            theme.primary_hover,
        ),
        Variant::Secondary => (theme.panel, theme.text, theme.control_border, theme.hover),
        Variant::Selected => (theme.selection, theme.text, theme.accent, theme.selection),
    };
    div()
        .id(id)
        .role(gpui::Role::Button)
        .tab_index(0)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .h(px(30.))
        .px_2()
        .rounded(px(6.))
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(text)
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .active(move |style| style.bg(theme.selection).text_color(theme.text))
        .focus(move |style| style.border_color(theme.accent))
        .on_click(on_click)
}
