//! The Appearance, SSH Agent, Editor, Terminal, Updates and MCP pages.

use std::{f32::consts::PI, path::Path};

use rune::{Color, El, Key, TextStyle, Transition, Tx, col, el, row, text};
use vela_core::{
    agent::AgentError,
    appearance::{Colors, Scheme, ThemeDef},
    path::abbreviate_path,
    settings::{TerminalColorSource, TerminalConfigSource},
};
use vela_terminal::colors::{effective_source, terminal_palette};

use super::{
    AGENT_INPUT, arrow_target,
    field::{controls, group, note, row_with, row_with_note, section, subtitle, value},
    focused_field,
    menu::{self, Picker},
};
use crate::{
    App,
    components::{
        button::{
            self, ButtonStyle, Variant as Button, icon_button, icon_text_button, small_button,
            small_icon_text_button,
        },
        motion,
        segmented::segmented,
        status_dot::status_dot,
        switch::switch,
        text_input::{self, Edits as _},
    },
    icons::{IconName, sized},
    terminal::{MAX_FONT, MIN_FONT},
    theme::{Theme, Variant, color, type_},
    workspace::{Dialog, UpdateState, Workspace},
};

pub const CREATE_THEME: &str = "settings/create-theme";
pub const PRERELEASES: &str = "settings/include-prereleases";
pub const CHECK_NOW: &str = "settings/check-now";
pub const UPDATE_STATUS: &str = "settings/update-status";
pub const COPY_ON_SELECT: &str = "settings/copy-on-select";
pub const TERMINAL_COLORS: &str = "settings/terminal-colors";

pub fn scheme_key(index: usize) -> String {
    format!("settings/scheme/{index}")
}

pub fn card_key(id: &str) -> String {
    format!("settings/theme/{id}")
}

pub fn orb_key(id: &str, variant: Variant) -> String {
    match variant {
        Variant::Light => format!("settings/theme/{id}/sun"),
        Variant::Dark => format!("settings/theme/{id}/moon"),
    }
}

pub fn action_key(id: &str, action: &str) -> String {
    format!("settings/theme/{id}/{action}")
}

// ----- Appearance -----

pub fn appearance(ws: &Workspace, columns: usize, t: &Theme) -> El {
    let appearance = &ws.appearance;
    let light = appearance.selected(Variant::Light);
    let dark = appearance.selected(Variant::Dark);
    let colors = appearance
        .preview
        .as_ref()
        .map_or((light.light, dark.dark), |(draft, _)| {
            (draft.light, draft.dark)
        });
    let schemes = [
        ("System", IconName::Monitor, Scheme::System),
        ("Light", IconName::Sun, Scheme::Light),
        ("Dark", IconName::Moon, Scheme::Dark),
    ];
    let small = |button: El| button.h(26.);
    section()
        .child(subtitle("Color Scheme", t))
        .child(
            row().key("settings/schemes").w_full().gap(12.).children(
                schemes
                    .into_iter()
                    .enumerate()
                    .map(|(index, scheme)| scheme_card(ws, index, scheme, colors, t)),
            ),
        )
        .child(
            row()
                .key("settings/themes-header")
                .w_full()
                .mt(12.)
                .items_center()
                .justify_between()
                .child(subtitle("Themes", t))
                .child(
                    row()
                        .gap(8.)
                        .child(
                            small(icon_text_button(
                                CREATE_THEME,
                                IconName::Palette,
                                "Create Theme",
                                Button::Secondary,
                                None,
                                t,
                            ))
                            .on_press(|s: &mut App, tx: &mut Tx| s.ws.open_theme_editor(None, tx)),
                        )
                        .child(
                            small(icon_text_button(
                                "settings/add-theme",
                                IconName::Plus,
                                "Add Theme",
                                Button::Secondary,
                                None,
                                t,
                            ))
                            .on_press(|s: &mut App, tx: &mut Tx| s.ws.add_theme(tx)),
                        ),
                ),
        )
        .children(ws.settings_page.theme_error.as_deref().map(|error| {
            text(error)
                .key("settings/theme-error")
                .font(type_::META)
                .color(t.danger)
                .wrap()
        }))
        .child(
            col()
                .key("settings/themes")
                .child_exit(Transition::none())
                .w_full()
                .gap(12.)
                .children(
                    appearance
                        .themes
                        .chunks(columns)
                        .enumerate()
                        .map(|(line, themes)| {
                            row()
                                .key(format!("settings/themes/{line}"))
                                .child_exit(Transition::none())
                                .w_full()
                                .gap(12.)
                                .children(themes.iter().enumerate().map(|(column, theme)| {
                                    theme_card(
                                        ws,
                                        line * columns + column,
                                        columns,
                                        theme,
                                        (light.id == theme.id, dark.id == theme.id),
                                        t,
                                    )
                                }))
                                // As wide as a card: its padding and borders count too.
                                .children((themes.len()..columns).map(|column| {
                                    el().key(format!("space/{column}")).grow(1.).px(17.)
                                }))
                        }),
                ),
        )
        .children(
            appearance
                .errors
                .iter()
                .enumerate()
                .map(|(index, error)| note(error, t).key(format!("settings/load-error/{index}"))),
        )
}

fn card(key: String, t: &Theme) -> El {
    col()
        .key(key)
        .role("button")
        .focusable(true)
        .grow(1.)
        .shrink()
        .min_w(0.)
        .radius(12.)
        .border(1., t.border)
        .border_layout()
        .fill(t.panel)
        .hover_fill(t.hover)
        .focus_fill(t.hover)
        .focus_border(t.accent)
        .no_focus_ring()
}

fn scheme_card(
    ws: &Workspace,
    index: usize,
    (label, icon, scheme): (&'static str, IconName, Scheme),
    colors: (Colors, Colors),
    t: &Theme,
) -> El {
    let selected = ws.settings.appearance.scheme == scheme;
    let sides = [
        (scheme != Scheme::Dark).then_some(&colors.0),
        (scheme != Scheme::Light).then_some(&colors.1),
    ];
    let count = sides.iter().flatten().count();
    let preview = row().w_full().h(120.).children(
        sides
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(side, colors)| miniature(colors, side == 0, side + 1 == count)),
    );
    card(scheme_key(index), t)
        .label(label)
        .checked(selected)
        .border(2., if selected { t.accent } else { t.border })
        .padding(8.)
        .gap(8.)
        .child(preview)
        .child(
            row()
                .w_full()
                .justify_center()
                .items_center()
                .gap(4.)
                .child(sized(icon, 12.).color(t.secondary_text))
                .child(text(label).font(type_::META).color(t.text).a11y_hidden()),
        )
        .on_press(move |s: &mut App, _: &mut Tx| s.ws.set_scheme(scheme))
        .on_key(move |_: &mut App, event, tx: &mut Tx| {
            let next = arrow_target(index, 1, 3, &event.key);
            if let Some(next) = next {
                tx.focus(scheme_key(next), true);
            }
            next.is_some()
        })
}

fn theme_card(
    ws: &Workspace,
    index: usize,
    columns: usize,
    def: &ThemeDef,
    selected: (bool, bool),
    t: &Theme,
) -> El {
    let scheme = ws.settings.appearance.scheme;
    let variant_button = |variant: Variant| {
        let (icon, mode, selected) = match variant {
            Variant::Light => (IconName::Sun, "Light", selected.0),
            Variant::Dark => (IconName::Moon, "Dark", selected.1),
        };
        let ring = selected.then_some(match (scheme, variant) {
            (Scheme::Light, Variant::Dark) | (Scheme::Dark, Variant::Light) => 0.4,
            _ => 1.,
        });
        let label = format!("Use “{}” in {mode} Mode", def.name);
        let id = def.id.clone();
        orb(
            orb_key(&def.id, variant),
            variant.colors(def),
            icon,
            ring,
            t,
        )
        .label(if selected {
            format!("{label} (selected)")
        } else {
            label.clone()
        })
        .help(label)
        .on_press(move |s: &mut App, _: &mut Tx| {
            if s.ws.settings_page.editor.is_none() {
                s.ws.activate_theme(&id, Some(variant));
            }
        })
    };
    let action = |name: &'static str, label: &'static str, icon: IconName| {
        button::shell(action_key(&def.id, name), Button::Secondary, t)
            .label(label)
            .help(label)
            .size(24., 24.)
            .px(0.)
            .child(sized(icon, 14.).color(t.text))
    };
    let (edit, duplicate, delete) = (def.id.clone(), def.id.clone(), def.id.clone());
    let mut actions = row().gap(4.);
    if !def.builtin {
        actions = actions.child(
            action("edit", "Edit", IconName::Pencil)
                .on_press(move |s: &mut App, tx: &mut Tx| s.ws.open_theme_editor(Some(&edit), tx)),
        );
    }
    actions = actions.child(
        action("duplicate", "Duplicate", IconName::Copy)
            .on_press(move |s: &mut App, _: &mut Tx| s.ws.duplicate_theme(&duplicate)),
    );
    if !def.builtin {
        actions = actions.child(action("delete", "Delete", IconName::Trash).on_press(
            move |s: &mut App, tx: &mut Tx| {
                if !s.ws.settings_page.busy {
                    s.ws.open_dialog(Dialog::DeleteTheme(delete.clone()), tx);
                }
            },
        ));
    }
    let activate = def.id.clone();
    let key = card_key(&def.id);
    card(key.clone(), t)
        .label(def.name.as_str())
        .checked(selected.0 || selected.1)
        .h(124.)
        .padding(16.)
        .gap(8.)
        .justify_between()
        .child(
            row()
                .w_full()
                .justify_center()
                .items_center()
                .gap(24.)
                .child(variant_button(Variant::Light))
                .child(variant_button(Variant::Dark)),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(4.)
                .child(
                    text(def.name.as_str())
                        .font(type_::BODY_MEDIUM)
                        .color(t.text)
                        .shrink()
                        .truncate()
                        .a11y_hidden(),
                )
                .child(actions),
        )
        .on_press(move |s: &mut App, _: &mut Tx| {
            if s.ws.settings_page.editor.is_none() {
                s.ws.activate_theme(&activate, None);
            }
        })
        .on_key(move |s: &mut App, event, tx: &mut Tx| {
            if tx.focused() != Some(key.as_str()) {
                return false;
            }
            let themes = &s.ws.appearance.themes;
            let next = arrow_target(index, columns, themes.len(), &event.key);
            if let Some(next) = next {
                tx.focus(card_key(&themes[next].id), true);
            }
            next.is_some()
        })
}

/// Where a disc's edge falls on its bounding square's diagonal, so the gradient
/// spans the disc.
const EDGE: f32 = (1. - std::f32::consts::FRAC_1_SQRT_2) / 2.;

/// One mode of a theme: a 48 px disc from its accent to its background. The
/// theme in use wears an accent ring and the mode's badge.
fn orb(key: String, colors: &Colors, icon: IconName, ring: Option<f32>, t: &Theme) -> El {
    row()
        .key(key)
        .child_exit(Transition::none())
        .role("button")
        .focusable(true)
        .size(58., 58.)
        .items_center()
        .justify_center()
        .radius(29.)
        .border(2., Color::TRANSPARENT)
        .border_layout()
        .hover_fill(Theme::fade(t.accent, 0.10))
        .focus_border(t.accent)
        .no_focus_ring()
        .children(ring.map(|alpha| {
            el().key("ring")
                .absolute(1., 1.)
                .size(52., 52.)
                .radius(26.)
                .border(2., Theme::fade(t.accent, alpha))
        }))
        .child(
            el().key("disc")
                .size(48., 48.)
                .radius(24.)
                .border(1., color(colors.border))
                .border_layout()
                .linear_gradient(
                    PI * 0.75,
                    [
                        (EDGE, color(colors.accent)),
                        (1. - EDGE, color(colors.background)),
                    ],
                ),
        )
        .children(ring.map(|_| {
            row()
                .key("badge")
                .absolute(40., 40.)
                .size(16., 16.)
                .items_center()
                .justify_center()
                .radius(8.)
                .fill(color(colors.raised))
                .border(1., color(colors.border))
                .border_layout()
                .child(sized(icon, 10.).color(color(colors.text)))
        }))
}

/// A small drawing of the app in a theme's colours. `first` and `last`
/// round the outer corners of a two-sided preview.
fn miniature(colors: &Colors, first: bool, last: bool) -> El {
    let line = |width: f32, rgba: u32| {
        el().w(width)
            .max_w_full()
            .h(4.)
            .radius(2.)
            .fill(color(rgba))
    };
    let (left, right) = (if first { 6. } else { 0. }, if last { 6. } else { 0. });
    row()
        .grow(1.)
        .shrink()
        .min_w(0.)
        .h_full()
        .corners([left, right, right, left])
        .clip_corners([left, right, right, left])
        .fill(color(colors.background))
        .border(1., color(colors.border))
        .border_layout()
        .child(
            col()
                .w_frac(0.24)
                .h_full()
                .gap(8.)
                .padding(8.)
                .fill(color(colors.sidebar))
                .child(line(32., colors.secondary_text))
                .child(line(24., colors.control_border)),
        )
        .child(
            col()
                .grow(1.)
                .shrink()
                .min_w(0.)
                .child(
                    row()
                        .w_full()
                        .h(20.)
                        .px(8.)
                        .items_center()
                        .fill(color(colors.raised))
                        .border_sides([0., 0., 1., 0.], color(colors.border))
                        .child(line(28., colors.text)),
                )
                .child(
                    col()
                        .w_full()
                        .items_start()
                        .gap(8.)
                        .padding(8.)
                        .child(line(56., colors.text))
                        .child(line(38., colors.secondary_text))
                        .child(
                            row()
                                .items_center()
                                .gap(4.)
                                .padding(4.)
                                .w(64.)
                                .max_w_full()
                                .radius(6.)
                                .fill(color(colors.raised))
                                .border(1., color(colors.border))
                                .border_layout()
                                .children(
                                    [colors.success, colors.warning, colors.danger]
                                        .map(|rgba| el().size(6., 6.).radius(3.).fill(color(rgba))),
                                ),
                        )
                        .child(
                            row()
                                .items_center()
                                .px(4.)
                                .h(14.)
                                .w(80.)
                                .max_w_full()
                                .radius(6.)
                                .fill(color(colors.panel))
                                .border(1., color(colors.control_border))
                                .border_layout()
                                .child(el().size(5., 5.).radius(2.5).fill(color(colors.accent))),
                        ),
                ),
        )
}

// ----- SSH Agent -----

fn agent_status(ws: &Workspace, t: &Theme) -> (&'static str, Color) {
    match &ws.settings_page.agent_probe {
        None => ("checking…", t.secondary_text),
        Some(Ok(0)) => ("locked", t.warning),
        Some(Ok(_)) => ("available", t.success),
        Some(Err(AgentError::Unavailable)) => ("not found", t.secondary_text),
        Some(Err(AgentError::Refused | AgentError::Timeout)) => ("locked", t.warning),
        Some(Err(AgentError::Protocol(_))) => ("error", t.danger),
    }
}

pub fn agent(ws: &Workspace, t: &Theme) -> El {
    let page = &ws.settings_page;
    let (word, tone) = agent_status(ws, t);
    let status = row()
        .child_exit(Transition::none())
        .items_center()
        .gap(6.)
        .child(value(
            if page.bitwarden {
                "Bitwarden"
            } else {
                "SSH Agent"
            },
            t,
        ))
        .child(if page.agent_probe.is_none() {
            motion::spin(sized(IconName::Spinner, 12.).color(t.secondary_text))
                .key("settings/agent-spinner")
        } else {
            status_dot(tone, false).key("settings/agent-dot")
        })
        .child(
            text(word)
                .key("settings/agent-status")
                .font(type_::META)
                .color(tone),
        );
    let mut controls = controls().child(status).child(
        small_button("settings/change-agent", "Change…", Button::Secondary, t)
            .on_press(|s: &mut App, tx: &mut Tx| s.ws.edit_agent_socket(tx)),
    );
    if ws.settings.agent_socket.is_some() {
        let mut bitwarden = small_button(
            "settings/use-bitwarden",
            "Use Bitwarden Socket",
            Button::Secondary,
            t,
        )
        .on_press(|s: &mut App, _: &mut Tx| s.ws.use_bitwarden_socket());
        if let Some(hint) = &page.bitwarden_tooltip {
            bitwarden = bitwarden.description(hint.as_str()).help(hint.as_str());
        }
        controls = controls.child(bitwarden);
    }
    let socket = match &page.agent_input {
        Some(input) => row()
            .key("settings/agent-edit")
            .shrink()
            .min_w(0.)
            .items_center()
            .gap(8.)
            .child(
                focused_field(
                    text_input::field(
                        AGENT_INPUT,
                        "Agent Socket",
                        input,
                        "/path/to/agent.sock",
                        false,
                        page.focused.as_deref() == Some(AGENT_INPUT),
                        t,
                    ),
                    AGENT_INPUT,
                )
                .w(280.)
                .shrink()
                .min_w(0.)
                .edits(|s: &mut App| s.ws.settings_page.agent_input.as_mut())
                .on_input_key(|s: &mut App, event, _: &mut Tx| match event.key {
                    Key::Enter => {
                        s.ws.commit_agent_socket();
                        true
                    }
                    Key::Escape => {
                        s.ws.settings_page.agent_input = None;
                        true
                    }
                    _ => false,
                }),
            )
            .child(
                small_button("settings/save-agent", "Save", Button::Primary, t)
                    .on_press(|s: &mut App, _: &mut Tx| s.ws.commit_agent_socket()),
            )
            .child(
                small_button("settings/cancel-agent", "Cancel", Button::Secondary, t)
                    .on_press(|s: &mut App, _: &mut Tx| s.ws.settings_page.agent_input = None),
            ),
        None => text(
            ws.effective_socket()
                .map_or_else(|| "None".to_owned(), |path| abbreviate_path(path, 52)),
        )
        .key("settings/agent-path")
        .font(type_::MONO_META)
        .color(t.secondary_text),
    };
    section().child(group(
        vec![
            row_with(
                "Agent",
                Some("Used by all servers that authenticate with an SSH key."),
                controls,
                t,
            ),
            row_with("Socket", None, socket, t).child_exit(Transition::none()),
        ],
        t,
    ))
}

// ----- Editor -----

pub fn format_copies_size(bytes: u64) -> String {
    let (value, unit) = if bytes >= 1_000_000_000 {
        (bytes as f64 / 1_000_000_000., "GB")
    } else if bytes >= 1_000_000 {
        (bytes as f64 / 1_000_000., "MB")
    } else {
        (bytes as f64 / 1_000., "KB")
    };
    format!("{value:.1} {unit}")
}

pub fn editor(ws: &Workspace, t: &Theme) -> El {
    let copies = ws.settings_page.edit_copies;
    let caption = match copies {
        None => "Calculating…".to_owned(),
        Some((0, _, _)) => "No copies.".to_owned(),
        Some((count, bytes, _)) => format!(
            "{count} {} · {}. Copies with unuploaded changes are kept.",
            if count == 1 { "file" } else { "files" },
            format_copies_size(bytes)
        ),
    };
    let mut control = controls();
    if copies.is_some_and(|(_, _, folder)| folder) {
        control = control.child(
            small_button("settings/show-copies", "Show", Button::Secondary, t).on_press(
                |s: &mut App, _: &mut Tx| {
                    if let Ok(root) = crate::dev::edit_root() {
                        s.ws.reveal_from_settings(root, "Couldn't show the folder");
                    }
                },
            ),
        );
    }
    control = control.child(
        small_button("settings/clear-copies", "Clear…", Button::Secondary, t).on_press(
            |s: &mut App, tx: &mut Tx| {
                if !s.ws.settings_page.busy {
                    s.ws.open_dialog(Dialog::EmptyEdits, tx);
                }
            },
        ),
    );
    section()
        .child(group(
            vec![
                row_with(
                    "Open remote files with",
                    Some("Vela uploads your changes when you save in the editor."),
                    menu::trigger(ws, Picker::Editor, t),
                    t,
                ),
                row_with("Edit Copies", Some(&caption), control, t),
            ],
            t,
        ))
        .children(menu::error(ws, t))
}

// ----- Terminal -----

/// Two prompt lines in the colours and size the terminal uses.
fn terminal_preview(ws: &Workspace, size: f32, t: &Theme) -> El {
    let imported = &ws.terminals_shared.imported;
    let palette = terminal_palette(
        ws.settings.terminal_colors,
        imported.has_palette(),
        imported.palette,
        t.terminal,
    );
    let style = TextStyle::new(size, 400.).lh(size * 1.5).mono();
    let ink = Color::srgb(palette.foreground);
    let green = Color::srgb(palette.ansi[2]);
    let blue = Color::srgb(palette.ansi[4]);
    let cursor = palette.cursor.map_or(ink, Color::srgb);
    let part = |value: &str, color: Color| text(value).font(style).color(color);
    let prompt = || {
        [
            part("root@ubuntu", green),
            part(":", ink),
            part("~", blue),
            part("$", ink),
        ]
    };
    let space = rune::text::advance("  ", style);
    col()
        .key("settings/terminal-preview")
        .w_full()
        .padding(10.)
        .radius(8.)
        .border(1., t.border)
        .border_layout()
        .fill(Color::srgb(palette.background))
        .child(row().children(prompt()).child(part("ls", ink).ml(8.)))
        .child(
            row()
                .gap(space)
                .child(part("docs", blue))
                .child(part("scripts", blue))
                .child(part("notes.txt", ink)),
        )
        .child(
            row()
                .items_center()
                .children(prompt())
                .child(el().ml(8.).w((size * 0.6).max(6.)).h(size).fill(cursor)),
        )
}

/// − and + around the size, as one neutral pill.
fn font_stepper(size: f32, base: f32, t: &Theme) -> El {
    let current = size.round();
    let cell = |key: &'static str, sign: &'static str, label: &'static str, enabled, delta: f32| {
        let cell = row()
            .key(key)
            .role("button")
            .label(label)
            .help(label)
            .size(28., 24.)
            .items_center()
            .justify_center()
            .radius(5.)
            .child(
                text(sign)
                    .font(type_::BODY)
                    .color(if enabled { t.text } else { t.control_border })
                    .a11y_hidden(),
            );
        if enabled {
            cell.focusable(true)
                .ghost_button(t)
                .on_press(move |s: &mut App, tx: &mut Tx| {
                    if s.ws.terminals_shared.adjust(base, delta) {
                        s.ws.apply_font_size(tx);
                    }
                })
        } else {
            cell.disabled(true)
        }
    };
    row()
        .items_center()
        .radius(6.)
        .border(1., Color::TRANSPARENT)
        .fill(button::neutral(t).0)
        .child(cell(
            "settings/font-smaller",
            "−",
            "Decrease Font Size",
            current > MIN_FONT,
            -1.,
        ))
        .child(
            row()
                .h(24.)
                .min_w(52.)
                .px(8.)
                .items_center()
                .justify_center()
                .border_sides([0., 1., 0., 1.], t.border)
                .child(
                    text(format!("{current} pt"))
                        .key("settings/font-size")
                        .font(type_::BODY)
                        .color(t.text),
                ),
        )
        .child(cell(
            "settings/font-larger",
            "+",
            "Increase Font Size",
            current < MAX_FONT,
            1.,
        ))
}

pub fn terminal(ws: &Workspace, t: &Theme) -> El {
    let shared = &ws.terminals_shared;
    let imported = &shared.imported;
    let has_palette = imported.has_palette();
    let source = ws.settings.terminal_colors;
    let base = imported.size;
    let size = shared.effective_size(base);

    let mut size_control =
        controls().child(font_stepper(size, base, t).key("settings/font-stepper"));
    if ws.settings.terminal_font_size.is_some() {
        size_control = size_control.child(
            icon_button(
                "settings/reset-font-size",
                "Reset Font Size to Configuration Default",
                IconName::RotateCcw,
                Button::Secondary,
                t,
            )
            .help("Reset Font Size")
            .size(24., 24.)
            .px(0.)
            .on_press(move |s: &mut App, tx: &mut Tx| {
                if s.ws.terminals_shared.reset(base) {
                    s.ws.apply_font_size(tx);
                }
            }),
        );
    }

    let imported_default = imported.copy_on_select;
    let copy = ws
        .settings
        .terminal_copy_on_select
        .unwrap_or(imported_default);

    let effective = effective_source(source, has_palette);
    let colors_description = match effective {
        TerminalColorSource::Theme => {
            let variant = ws.appearance.variant(ws.environment.get().dark);
            format!(
                "Uses the terminal colors of the “{}” theme.",
                ws.appearance.selected(variant).name
            )
        }
        TerminalColorSource::Imported => format!(
            "Uses the colors from {}.",
            imported
                .path
                .as_deref()
                .and_then(Path::file_name)
                .map_or_else(|| "configuration".into(), |name| name.to_string_lossy())
        ),
    };
    let unavailable = (!has_palette).then_some("Imported colors unavailable");
    let colors_control = col()
        .child_exit(Transition::none())
        .items_end()
        .gap(4.)
        .child(segmented(
            TERMINAL_COLORS,
            "Colors",
            &[("Vela theme", None), ("Imported", unavailable)],
            Some(usize::from(effective == TerminalColorSource::Imported)),
            t,
            |s: &mut App, index, _: &mut Tx| {
                let source = [TerminalColorSource::Theme, TerminalColorSource::Imported][index];
                if source != s.ws.settings.terminal_colors {
                    let mut next = s.ws.settings.clone();
                    next.terminal_colors = source;
                    s.ws.save_settings(next);
                }
            },
        ))
        .children(unavailable.map(|reason| value(reason, t).key("settings/no-imported-colors")));

    let mut config_control = controls();
    if let Some(path) = imported.path.clone() {
        config_control = config_control.child(
            small_button(
                "settings/show-terminal-config",
                "Show",
                Button::Secondary,
                t,
            )
            .on_press(move |s: &mut App, _: &mut Tx| {
                s.ws.reveal_from_settings(path.clone(), "Couldn't show the file")
            }),
        );
    }
    config_control = config_control.child(
        small_icon_text_button(
            "settings/reload-terminal-config",
            IconName::Refresh,
            "Reload",
            Button::Secondary,
            t,
        )
        .on_press(|s: &mut App, _: &mut Tx| s.ws.read_terminal_config()),
    );
    let external = shared.external.selected().map_or_else(
        || "No supported external terminal found.".to_owned(),
        |terminal| format!("Opens new SSH sessions in {}.", terminal.preset.name),
    );
    let config_description = match imported.path.as_deref() {
        Some(path) => abbreviate_path(path, 52),
        None if ws.settings.terminal_config == TerminalConfigSource::None => {
            "Uses Vela defaults.".into()
        }
        None => "No supported configuration file found.".into(),
    };
    let font_description = if cfg!(target_os = "macos") {
        "Use ⌘+, ⌘−, or ⌘0. The size is saved across launches."
    } else {
        "Use Ctrl+Shift++, Ctrl+Shift+−, or Ctrl+Shift+0. The size is saved across launches."
    };

    section()
        .child(terminal_preview(ws, size, t))
        .child(group(
            vec![
                row_with(
                    "External Terminal",
                    Some(&external),
                    menu::trigger(ws, Picker::ExternalTerminal, t),
                    t,
                ),
                row_with(
                    "Configuration Source",
                    None,
                    menu::trigger(ws, Picker::TerminalConfig, t),
                    t,
                ),
                row_with(
                    "Configuration File",
                    Some(&config_description),
                    config_control,
                    t,
                ),
                row_with("Font Size", Some(font_description), size_control, t),
                row_with(
                    "Copy on Select",
                    Some("Copies selected terminal text to the clipboard."),
                    switch(COPY_ON_SELECT, "Copy on Select", copy, true, t).on_press(
                        move |s: &mut App, _: &mut Tx| {
                            let mut next = s.ws.settings.clone();
                            let current = next.terminal_copy_on_select.unwrap_or(imported_default);
                            next.terminal_copy_on_select = Some(!current);
                            s.ws.save_settings(next);
                        },
                    ),
                    t,
                ),
                row_with("Font", None, value(ws.terminal_family(), t), t),
                row_with("Colors", Some(&colors_description), colors_control, t),
            ],
            t,
        ))
        .children(menu::error(ws, t))
}

// ----- Updates -----

/// What the updater is doing, and whether it went wrong.
pub fn update_status(ws: &Workspace) -> (String, bool) {
    match (&ws.update_state, &ws.update_outcome) {
        (UpdateState::Checking, _) => ("Checking for updates…".into(), false),
        (UpdateState::Installing { release, progress }, _) => (
            format!("Installing v{}… {:.0}%", release.version, progress * 100.),
            false,
        ),
        (
            UpdateState::Available {
                error: Some(error), ..
            },
            _,
        ) => (error.clone(), true),
        (UpdateState::Available { release, .. }, _) if release.is_downgrade => (
            format!(
                "v{} is the latest stable version. Go back to it from the sidebar.",
                release.version
            ),
            false,
        ),
        (UpdateState::Available { release, .. }, _) => (
            format!(
                "v{} is available. Install it from the sidebar.",
                release.version
            ),
            false,
        ),
        (UpdateState::Idle, Some(Err(error))) => (error.clone(), true),
        (UpdateState::Idle, Some(Ok(()))) => ("Vela is up to date.".into(), false),
        (UpdateState::Idle, None) => ("Not checked yet.".into(), false),
    }
}

/// Keeps the focus while it can't be pressed, so that the keyboard stays on it
/// until the check it started ends.
fn check_button(ws: &Workspace, t: &Theme) -> El {
    let button = small_icon_text_button(
        CHECK_NOW,
        IconName::RefreshCw,
        "Check Now",
        Button::Secondary,
        t,
    );
    if ws.updating() {
        let rest = button::neutral(t).0;
        button
            .aria_disabled(true)
            .hover_fill(rest)
            .press_fill(rest)
            .opacity(0.55)
    } else {
        button.on_press(|s: &mut App, _: &mut Tx| s.ws.check_now())
    }
}

pub fn updates(ws: &Workspace, t: &Theme) -> El {
    let (status, failed) = update_status(ws);
    let tone = if failed { t.danger } else { t.secondary_text };
    let version = controls()
        .gap(12.)
        .child(value(super::nav::VERSION, t))
        .child(check_button(ws, t));
    section().child(group(
        vec![
            row_with_note(
                "Current Version",
                Some(note(&status, t).key(UPDATE_STATUS).color(tone)),
                version,
                t,
            ),
            row_with(
                "Include Prereleases",
                Some("Get early versions of Vela through the updater."),
                switch(
                    PRERELEASES,
                    "Include Prereleases",
                    ws.settings.include_prereleases,
                    true,
                    t,
                )
                .on_press(|s: &mut App, _: &mut Tx| {
                    let mut next = s.ws.settings.clone();
                    next.include_prereleases = !next.include_prereleases;
                    s.ws.save_settings(next);
                    s.ws.recheck_for_updates();
                }),
                t,
            ),
        ],
        t,
    ))
}
