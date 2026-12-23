//! The Files, Both and Terminal switch in the connected header: icon
//! and label pills on a filled track, the selected pill raised on the panel
//! colour with a control border so it stands out in light mode too.

use rune::{Color, El, Transition, Tx, row, text};

use crate::{
    components::button,
    icons::{IconName, sized},
    theme::{Theme, type_},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionView {
    Files,
    /// The files above the dock with the terminal.
    Both,
    Terminal,
}

impl SessionView {
    pub const ALL: [Self; 3] = [Self::Files, Self::Both, Self::Terminal];

    pub fn label(self) -> &'static str {
        match self {
            Self::Files => "Files",
            Self::Both => "Both",
            Self::Terminal => "Terminal",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Files => "session-switch/files",
            Self::Both => "session-switch/both",
            Self::Terminal => "session-switch/terminal",
        }
    }

    pub fn shows_files(self) -> bool {
        self != Self::Terminal
    }

    pub fn shows_terminal(self) -> bool {
        self != Self::Files
    }

    fn icon(self) -> IconName {
        match self {
            Self::Files => IconName::Folder,
            Self::Both => IconName::PanelBottom,
            Self::Terminal => IconName::SquareTerminal,
        }
    }

    pub fn shortcut(self) -> &'static str {
        match self {
            Self::Files => crate::keys::shortcut("⌘1", "Ctrl+1"),
            Self::Both => crate::keys::shortcut("⌘3", "Ctrl+3"),
            Self::Terminal => crate::keys::shortcut("⌘2", "Ctrl+2"),
        }
    }
}

/// Track and selected pill colours: the track is the hover fill, the pill
/// the raised surface with a control border, which keeps at least 3:1
/// against the track in every built-in theme (see the tests).
pub fn colors(t: &Theme) -> (Color, Color, Color) {
    (t.hover, t.raised, t.control_border)
}

/// Its natural width, before it has been laid out.
pub fn width(icons: bool) -> f32 {
    let item = |view: SessionView| {
        let label = if icons {
            0.
        } else {
            6. + crate::details::label_width(view.label(), 13.)
        };
        16. + 14. + 2. + label
    };
    4. + 2. * 2. + SessionView::ALL.map(item).iter().sum::<f32>()
}

/// `icons` leaves the labels to the tooltips.
pub fn session_switch<S: 'static>(
    current: SessionView,
    icons: bool,
    t: &Theme,
    switch: impl Fn(&mut S, SessionView, &mut Tx) + Clone + 'static,
) -> El {
    let (track, pill, edge) = colors(t);
    row()
        .key("session-switch")
        .role("tablist")
        .label("View")
        .items_center()
        .gap(2.)
        .padding(2.)
        .radius(8.)
        .fill(track)
        .children(SessionView::ALL.map(|view| {
            let on = view == current;
            let switch = switch.clone();
            let ink = if on { t.text } else { t.secondary_text };
            let item = row()
                .key(view.key())
                .child_exit(Transition::none())
                .role("tab")
                .label(view.label())
                .checked(on)
                .focusable(true)
                .h(24.)
                .px(8.)
                .gap(6.)
                .items_center()
                .radius(6.)
                .border(1., if on { edge } else { Color::TRANSPARENT })
                .help(format!("{} · {}", view.label(), view.shortcut()))
                .child(sized(view.icon(), 14.).color(ink))
                .children((!icons).then(|| {
                    text(view.label())
                        .font(type_::BODY_MEDIUM)
                        .color(ink)
                        .a11y_hidden()
                }))
                .on_press(move |s: &mut S, tx: &mut Tx| switch(s, view, tx));
            let item = button::focus(item, t);
            if on {
                item.fill(pill).shadow(1., 2., Theme::fade(t.overlay, 0.5))
            } else {
                item.hover_fill(Theme::fade(t.text, 0.06))
            }
        }))
}
