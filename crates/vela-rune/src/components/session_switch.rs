//! The Files/Terminal switch in the connected header (user change c): icon
//! and label pills on a filled track, the selected pill raised on the panel
//! colour with a control border so it stands out in light mode too.

use rune::{Color, El, Tx, row, text};

use crate::{
    icons::{IconName, sized},
    theme::{Theme, type_},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionView {
    Files,
    Terminal,
}

impl SessionView {
    pub fn label(self) -> &'static str {
        match self {
            Self::Files => "Files",
            Self::Terminal => "Terminal",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Files => "session-switch/files",
            Self::Terminal => "session-switch/terminal",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Files => IconName::Folder,
            Self::Terminal => IconName::SquareTerminal,
        }
    }

    pub fn shortcut(self) -> &'static str {
        match self {
            Self::Files => crate::keys::shortcut("⌘1", "Ctrl+1"),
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

pub fn session_switch<S: 'static>(
    current: SessionView,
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
        .children([SessionView::Files, SessionView::Terminal].map(|view| {
            let on = view == current;
            let switch = switch.clone();
            let ink = if on { t.text } else { t.secondary_text };
            let item = row()
                .key(view.key())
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
                .focus_border(t.accent)
                .no_focus_ring()
                .help(format!("{} · {}", view.label(), view.shortcut()))
                .child(sized(view.icon(), 14.).color(ink))
                .child(
                    text(view.label())
                        .font(type_::BODY_MEDIUM)
                        .color(ink)
                        .a11y_hidden(),
                )
                .on_press(move |s: &mut S, tx: &mut Tx| switch(s, view, tx));
            if on {
                item.fill(pill).shadow(1., 2., Theme::fade(t.overlay, 0.5))
            } else {
                item.hover_fill(Theme::fade(t.text, 0.06))
            }
        }))
}
