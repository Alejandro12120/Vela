use std::{
    cell::Cell,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    Animation, AnimationExt, AnyElement, App, AppContext, ClickEvent, Div, Entity, FocusHandle,
    Font, FontWeight, Pixels, SharedString, Stateful, TextRun, Window, div, prelude::*, px,
};
use vela_core::{Session, config::Server};

use crate::{
    components::{
        button::{Variant, icon_button, icon_text_button},
        motion,
    },
    context_menu::Tooltip,
    dev,
    icons::IconName,
    left_pane::LeftPicker,
    pane::{Pane, PaneMemory, Source},
    terminal::view::TerminalView,
    theme::Theme,
    transfers_view::{TransferOverlay, Transfers},
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum SessionView {
    #[default]
    Files,
    Terminal,
}

impl SessionView {
    fn label(self) -> &'static str {
        match self {
            Self::Files => "Files",
            Self::Terminal => "Terminal",
        }
    }
}

pub const MCP_LABEL_MAX: Pixels = px(160.);
const ICON_BUTTON_WIDTH: Pixels = px(26.);
// Icon, label gap, horizontal padding and borders.
pub const HEADER_BUTTON_CHROME: Pixels = px(16. + 6. + 8. + 2.);

/// Widths that decide whether the key exchange indicator keeps its label.
#[derive(Clone, Copy)]
pub struct SecurityWidths {
    /// Sidebar toggle, view tabs, name and destination at their natural width.
    pub identity: Pixels,
    /// The longest state label, so every server drops its label at the same
    /// window width.
    pub widest: Pixels,
    /// This state's labelled width.
    pub label: Pixels,
}

pub struct SessionHeaderLayout {
    pub compact: bool,
    pub terminal_icon_only: bool,
    disconnect_icon_only: bool,
    pub mcp_label_max: Pixels,
    /// The key exchange indicator drops its label before the name or
    /// destination would truncate.
    pub security_icon_only: bool,
    /// Width of the indicator as laid out.
    pub security_width: Pixels,
}

impl SessionHeaderLayout {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        pane_width: Pixels,
        identity_width: Pixels,
        security: SecurityWidths,
        agents: Option<Pixels>,
        mcp_label: Option<Pixels>,
        edits: Pixels,
        terminal: (Option<Pixels>, bool),
        disconnect: Pixels,
    ) -> Self {
        // Header padding and the two gaps between the three action groups.
        let available = pane_width - px(16.);
        let mut actions = edits + disconnect;
        if let Some(label) = mcp_label {
            actions += px(24.) + HEADER_BUTTON_CHROME + label;
        }
        if let Some(agents) = agents {
            actions += agents + px(4.);
        }
        let (terminal, show_new_terminal) = terminal;
        if let Some(terminal) = terminal {
            actions += terminal + px(4.);
        }
        if show_new_terminal {
            actions += ICON_BUTTON_WIDTH + px(4.);
        }
        let compact = pane_width < px(708.)
            || (agents.is_some() && available < identity_width + px(4.) + actions);
        let terminal_icon_only = compact && actions > available && terminal.is_some();
        if terminal_icon_only {
            actions -= terminal.unwrap_or_default() - ICON_BUTTON_WIDTH;
        }
        let disconnect_icon_only = compact && actions > available;
        if disconnect_icon_only {
            actions -= disconnect - ICON_BUTTON_WIDTH;
        }
        let mcp_label_max = if compact && actions > available {
            (mcp_label.unwrap_or_default() - (actions - available)).max(px(0.))
        } else {
            MCP_LABEL_MAX
        };
        // Compact headers give the identity its own row.
        let identity_room = if compact {
            available
        } else {
            available - actions - px(4.)
        };
        // The label goes before the name or destination would truncate.
        let security_icon_only = identity_room < security.identity + px(8.) + security.widest;
        Self {
            compact,
            terminal_icon_only,
            disconnect_icon_only,
            mcp_label_max,
            security_icon_only,
            security_width: if security_icon_only {
                crate::connection_security::ICON_ONLY_WIDTH
            } else {
                security.label
            },
        }
    }
}

pub fn header_text_width(window: &Window, label: &str, size: f32) -> Pixels {
    // Match the workspace's system font and the buttons' medium weight.
    let line = label.split('\n').next().unwrap_or_default();
    let run = TextRun {
        len: line.len(),
        font: Font {
            weight: FontWeight::MEDIUM,
            ..Font::default()
        },
        color: Default::default(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_line(line.to_owned().into(), px(size), &[run], None)
        .width
        .ceil()
}

pub fn session_identity_width(window: &Window) -> Pixels {
    // Sidebar toggle, both view tabs, their gaps, and room for name and destination.
    px(24. + 16. + 120. + 80.)
        + [SessionView::Files, SessionView::Terminal]
            .into_iter()
            .map(|view| {
                HEADER_BUTTON_CHROME - px(2.) + header_text_width(window, view.label(), 13.)
            })
            .sum::<Pixels>()
}

/// The identity row's content without truncation: sidebar toggle, gaps, view
/// tabs, the server name and `user@host` (at least its 80 px minimum).
pub fn session_identity_content_width(window: &Window, name: &str, destination: &str) -> Pixels {
    session_identity_width(window) - px(120. + 80.)
        + header_text_width(window, name, 13.)
        + header_text_width(window, destination, 13.).max(px(80.))
}

pub fn session_action_button(
    id: &'static str,
    icon: IconName,
    label: impl Into<SharedString>,
    icon_only: bool,
    theme: Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let label = label.into();
    if icon_only {
        icon_button(id, label.clone(), icon, Variant::Secondary, theme, on_click)
            .w(ICON_BUTTON_WIDTH)
            .px_0()
            .hoverable_tooltip(move |_, cx| cx.new(|_| Tooltip(label.clone())).into())
    } else {
        icon_text_button(id, icon, label, Variant::Secondary, None, theme, on_click).px_1()
    }
    .h(ICON_BUTTON_WIDTH)
}

pub struct Panes {
    pub view: SessionView,
    pub terminal: Option<Entity<TerminalView>>,
    pub terminals: Vec<Entity<TerminalView>>,
    pub next_terminal: usize,
    pub terminal_scroll: gpui::ScrollHandle,
    pub switched: Option<Instant>,
    bounds: Rc<Cell<gpui::Bounds<Pixels>>>,
    local: Entity<Pane>,
    left_server: Option<(String, Entity<Pane>)>,
    remote: Entity<Pane>,
    initial_remote_path: PathBuf,
    left_picker: Entity<LeftPicker>,
    local_focus: FocusHandle,
    remote_focus: FocusHandle,
    sidebar: Rc<Cell<bool>>,
    transfers: Entity<Transfers>,
    overlay: Entity<TransferOverlay>,
}

impl Panes {
    pub fn new(
        session: Session,
        left_picker: Entity<LeftPicker>,
        remote_path: PathBuf,
        memory: PaneMemory,
        sidebar: Rc<Cell<bool>>,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let transfers = cx.new(|cx| Transfers::new(session.clone(), cx));
        let overlay = cx.new(|cx| TransferOverlay::new(transfers.clone(), cx));
        let local_focus = cx.focus_handle().tab_stop(true);
        let remote_focus = cx.focus_handle().tab_stop(true);
        let local_path = dev::local_root()
            .or_else(std::env::home_dir)
            .unwrap_or_else(|| "/".into());
        let local = cx.new(|cx| {
            Pane::new(
                Source::Local,
                local_path,
                memory.local,
                sidebar.clone(),
                local_focus.clone(),
                remote_focus.clone(),
                cx,
            )
        });
        let remote = cx.new(|cx| {
            Pane::new(
                Source::Remote(session),
                remote_path.clone(),
                memory.remote,
                sidebar.clone(),
                remote_focus.clone(),
                local_focus.clone(),
                cx,
            )
        });
        local.update(cx, |pane, cx| {
            pane.set_left_picker(left_picker.clone());
            pane.wire(remote.downgrade(), transfers.clone());
            pane.start(window, cx);
        });
        remote.update(cx, |pane, cx| {
            pane.wire(local.downgrade(), transfers.clone());
            pane.start(window, cx);
        });
        if dev::drop_highlight() {
            crate::pane::finder::dev_drop_highlight(window, cx);
        }
        let copy_paths = dev::copy_paths();
        let paste = dev::paste_remote();
        if !copy_paths.is_empty() || paste {
            remote.update(cx, |_, cx| {
                let timer = cx.background_executor().timer(Duration::from_millis(500));
                cx.spawn_in(window, async move |pane, cx| {
                    timer.await;
                    let _ = pane.update_in(cx, |pane, window, cx| {
                        if !copy_paths.is_empty() {
                            pane.dev_copy(copy_paths, window, cx);
                        }
                        if paste {
                            pane.finder_paste(window, cx);
                        }
                    });
                })
                .detach();
            });
        }
        if let Some(spec) = dev::transfer() {
            let pane = match spec.direction {
                vela_core::transfer::Direction::Upload => remote.downgrade(),
                vela_core::transfer::Direction::Download => local.downgrade(),
                vela_core::transfer::Direction::Relay => unreachable!("dev transfer is local"),
            };
            transfers.update(cx, |queue, cx| {
                let delay = dev::transfer_delay();
                if delay.is_zero() {
                    queue.enqueue(spec, pane, window, cx);
                } else {
                    let timer = cx.background_executor().timer(delay);
                    cx.spawn_in(window, async move |queue, cx| {
                        timer.await;
                        let _ = queue.update_in(cx, |queue, window, cx| {
                            queue.enqueue(spec, pane, window, cx);
                        });
                    })
                    .detach();
                }
            });
        }
        if let Some(state) = dev::file_state()
            && let Some((side, action)) = state.split_once(':')
        {
            let pane = if side == "remote" { &remote } else { &local };
            let action = action.to_owned();
            pane.update(cx, |_, cx| {
                let timer = cx.background_executor().timer(Duration::from_millis(500));
                cx.spawn_in(window, async move |pane, cx| {
                    timer.await;
                    let _ =
                        pane.update_in(cx, |pane, window, cx| pane.dev_state(&action, window, cx));
                })
                .detach();
            });
        }
        Self {
            bounds: Rc::default(),
            view: SessionView::Files,
            terminal: None,
            terminals: Vec::new(),
            next_terminal: 1,
            terminal_scroll: gpui::ScrollHandle::new(),
            switched: None,
            local,
            left_server: None,
            remote,
            initial_remote_path: remote_path,
            left_picker,
            local_focus,
            remote_focus,
            sidebar,
            transfers,
            overlay,
        }
    }

    pub fn left(&self) -> &Entity<Pane> {
        self.left_server
            .as_ref()
            .map_or(&self.local, |(_, pane)| pane)
    }

    pub fn initial_remote_path(&self) -> &std::path::Path {
        &self.initial_remote_path
    }

    pub fn set_left(
        &mut self,
        server: Option<(String, String, Session, PathBuf)>,
        waiting: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Entity<Pane>> {
        self.local
            .update(cx, |pane, cx| pane.set_left_waiting(waiting, cx));
        if self.left_server.as_ref().map(|(id, _)| id) == server.as_ref().map(|(id, ..)| id) {
            return None;
        }
        self.left_server = server.map(|(id, name, session, path)| {
            let pane = cx.new(|cx| {
                Pane::new(
                    Source::Remote(session),
                    path,
                    Default::default(),
                    self.sidebar.clone(),
                    self.local_focus.clone(),
                    self.remote_focus.clone(),
                    cx,
                )
            });
            pane.update(cx, |pane, cx| {
                pane.set_left_picker(self.left_picker.clone());
                pane.set_server_name(name);
                pane.wire(self.remote.downgrade(), self.transfers.clone());
                pane.start(window, cx);
            });
            (id, pane)
        });
        let left = self.left().downgrade();
        self.remote.update(cx, |pane, cx| {
            pane.wire(left, self.transfers.clone());
            cx.notify();
        });
        self.left_server.as_ref().map(|(_, pane)| pane.clone())
    }

    pub fn local(&self) -> &Entity<Pane> {
        &self.local
    }

    pub fn remote(&self) -> &Entity<Pane> {
        &self.remote
    }

    pub fn pane_for_server(&self, owner: &str, server: &str) -> Option<&Entity<Pane>> {
        if owner == server {
            Some(&self.remote)
        } else {
            self.left_server
                .as_ref()
                .filter(|(id, _)| id == server)
                .map(|(_, pane)| pane)
        }
    }

    pub fn overlay(&self) -> Entity<TransferOverlay> {
        self.overlay.clone()
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        if self.view == SessionView::Terminal
            && let Some(terminal) = &self.terminal
        {
            terminal.update(cx, |terminal, cx| terminal.focus(window, cx));
        } else {
            self.local_focus.focus(window, cx);
        }
    }

    fn body(&self, theme: Theme, cx: &App) -> AnyElement {
        let ratio = cx
            .global::<crate::file_layout::FileLayout>()
            .settings
            .effective_ratio(f32::from(self.bounds.get().size.width));
        let bounds = self.bounds.clone();
        let files = || {
            div()
                .size_full()
                .flex()
                .when(!theme.glassy, |body| body.bg(theme.panel))
                .relative()
                .child(
                    gpui::canvas(
                        {
                            let bounds = bounds.clone();
                            move |rect, _, cx| {
                                if bounds.replace(rect) != rect {
                                    cx.defer(|cx| cx.refresh_windows());
                                }
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size_full(),
                )
                .child(
                    div()
                        .w(gpui::relative(ratio))
                        .flex()
                        .flex_col()
                        .h_full()
                        .flex_none()
                        .min_w_0()
                        .child(self.left().clone()),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .h_full()
                        .min_w_0()
                        .child(self.remote.clone()),
                )
                .child(
                    div()
                        .absolute()
                        .left(gpui::relative(ratio))
                        .top_0()
                        .bottom_0()
                        .w(px(0.))
                        .child(crate::file_layout::handle(
                            "pane-divider",
                            crate::file_layout::Target::Split,
                            bounds.clone(),
                            theme,
                            cx,
                        )),
                )
                .child(crate::file_layout::pointer())
        };
        let terminal = || {
            div()
                .size_full()
                .flex()
                .when(!theme.glassy, |body| body.bg(theme.panel))
                .children(self.terminal.clone())
        };
        let current = match self.view {
            SessionView::Files => files(),
            SessionView::Terminal => terminal(),
        };
        let mut body = div()
            .id("session-body")
            .relative()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden();
        if let Some(switched) = self.switched
            && switched.elapsed() < motion::FAST
        {
            let previous = match self.view {
                SessionView::Files => terminal(),
                SessionView::Terminal => files(),
            };
            let id = ("session-view", self.view as u32);
            body = body.child(previous.absolute().inset_0()).child(
                current.relative().occlude().with_animation(
                    id,
                    Animation::new(motion::FAST),
                    |view, progress| view.opacity(progress),
                ),
            );
        } else {
            body = body.child(current);
        }
        body.into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &self,
        cx: &App,
        server: &Server,
        controls: (
            impl IntoElement,
            impl IntoElement,
            Option<AnyElement>,
            SessionHeaderLayout,
            Option<AnyElement>,
            AnyElement,
        ),
        theme: Theme,
        action_groups: (impl IntoElement, impl IntoElement),
        edit_status: impl IntoElement,
        disconnect: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        let (sidebar_button, view_switch, external_terminal_button, layout, tab_strip, security) =
            controls;
        let (mcp_header, edit_header) = action_groups;
        let identity = div()
            .flex_1()
            .min_w_0()
            .h(px(40.))
            .flex()
            .items_center()
            .gap_1()
            .child(sidebar_button)
            .child(view_switch)
            // The name keeps its natural width. `user@host` and the key
            // exchange indicator start from zero width and take what is left;
            // `user@host` shrinks to 80 px before the name.
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(server.display_name().to_owned()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(80. + 8.) + layout.security_width)
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .min_w(px(80.))
                            .truncate()
                            .text_color(theme.secondary_text)
                            .child(format!("{}@{}", server.user, server.host)),
                    )
                    .child(security),
            );
        let actions = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_3()
            .child(mcp_header)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(edit_header)
                    .children(external_terminal_button),
            )
            .child(session_action_button(
                "disconnect",
                IconName::Unplug,
                "Disconnect",
                layout.disconnect_icon_only,
                theme,
                disconnect,
            ))
            .when(layout.compact, |actions| actions.justify_end().pb_2());
        div()
            .id("main")
            .relative()
            .min_w_0()
            .min_h_0()
            .flex_1()
            .flex()
            .flex_col()
            .when(!theme.glassy, |session| session.bg(theme.panel))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .gap_1()
                    .px_2()
                    .when(theme.glassy, |header| header.bg(theme.chrome(theme.panel)))
                    .border_b_1()
                    .border_color(theme.border)
                    .when(layout.compact, |header| header.flex_col().gap_0())
                    .child(identity)
                    .child(actions),
            )
            .children(tab_strip)
            .child(self.body(theme, cx))
            .child(edit_status)
            .child(self.transfers.clone())
    }
}

pub fn session_switch(
    current: SessionView,
    theme: Theme,
    switch: impl Fn(SessionView, &mut Window, &mut App) + Clone + 'static,
) -> Div {
    div()
        .flex_none()
        .flex()
        .gap_1()
        .children([SessionView::Files, SessionView::Terminal].map(|view| {
            let switch = switch.clone();
            let name = match view {
                SessionView::Files => IconName::Folder,
                SessionView::Terminal => IconName::SquareTerminal,
            };
            icon_text_button(
                view.label(),
                name,
                view.label(),
                if current == view {
                    Variant::Selected
                } else {
                    Variant::Secondary
                },
                None,
                theme,
                move |_, window, cx| switch(view, window, cx),
            )
            .tooltip(crate::context_menu::tooltip(format!(
                "{} · {}",
                view.label(),
                match view {
                    SessionView::Files => crate::keybindings::shortcut("⌘1", "Ctrl+1"),
                    SessionView::Terminal => crate::keybindings::shortcut("⌘2", "Ctrl+2"),
                }
            )))
            .h(px(26.))
            .px_1()
            .gap_1()
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECURITY: SecurityWidths = SecurityWidths {
        identity: px(330.),
        widest: px(102.),
        label: px(90.),
    };

    #[test]
    fn security_label_drops_before_the_identity_truncates() {
        let layout = |pane_width, agents| {
            SessionHeaderLayout::new(
                px(pane_width),
                px(380.),
                SECURITY,
                agents,
                None,
                px(83.),
                (None, false),
                px(98.),
            )
        };
        // Wide: the label fits beside the actions.
        let wide = layout(1048., None);
        assert!(!wide.compact && !wide.security_icon_only);
        assert_eq!(wide.security_width, px(90.));
        // Compact rows give the identity the full width: 504 - 16 >= 440.
        let compact = layout(504., None);
        assert!(compact.compact && !compact.security_icon_only);
        // Too narrow for the widest label, even if this one would fit.
        let narrow = layout(450., None);
        assert!(narrow.security_icon_only);
        assert_eq!(
            narrow.security_width,
            crate::connection_security::ICON_ONLY_WIDTH
        );
        // Beside the actions: room left after Edits and Disconnect, but not
        // once Agents also share the row.
        assert!(!layout(708., None).security_icon_only);
        let crowded = layout(720., Some(px(130.)));
        assert!(!crowded.compact && crowded.security_icon_only);
    }

    #[test]
    fn agents_can_require_compact_before_the_regular_breakpoint() {
        let layout = |agents, terminal| {
            SessionHeaderLayout::new(
                px(868.),
                px(380.),
                SECURITY,
                agents,
                Some(px(96.)),
                px(83.),
                (terminal, terminal.is_some()),
                px(98.),
            )
        };
        assert!(!layout(None, Some(px(110.))).compact);
        assert!(!layout(Some(px(99.)), None).compact);
        assert!(layout(Some(px(99.)), Some(px(110.))).compact);
    }

    #[test]
    fn header_reserves_new_terminal_width_only_for_single_tab() {
        let layout = |show_new_terminal| {
            SessionHeaderLayout::new(
                px(840.),
                px(380.),
                SECURITY,
                None,
                Some(px(96.)),
                px(83.),
                (Some(px(110.)), show_new_terminal),
                px(98.),
            )
        };
        // At this width the extra 26 px button and 4 px gap force labels
        // to collapse when Agents are present.
        let narrow = |show_new_terminal| {
            SessionHeaderLayout::new(
                px(565.),
                px(380.),
                SECURITY,
                Some(px(130.)),
                Some(px(60.)),
                px(83.),
                (Some(px(110.)), show_new_terminal),
                px(98.),
            )
        };
        assert!(!layout(false).terminal_icon_only);
        assert!(!layout(true).terminal_icon_only);
        assert!(!narrow(false).terminal_icon_only);
        assert!(narrow(true).terminal_icon_only);
    }

    #[test]
    fn compact_actions_reduce_labels_only_as_needed() {
        let layout = |pane_width, mcp_label| {
            SessionHeaderLayout::new(
                px(pane_width),
                px(380.),
                SECURITY,
                Some(px(130.)),
                Some(mcp_label),
                px(83.),
                (Some(px(110.)), true),
                px(98.),
            )
        };
        let ample = layout(700., MCP_LABEL_MAX);
        assert!(ample.compact);
        assert!(!ample.terminal_icon_only);
        assert!(!ample.disconnect_icon_only);

        let narrow = layout(550., px(60.));
        assert!(narrow.terminal_icon_only);
        assert!(!narrow.disconnect_icon_only);
        assert_eq!(narrow.mcp_label_max, MCP_LABEL_MAX);

        let minimum = layout(408., MCP_LABEL_MAX);
        assert!(minimum.terminal_icon_only);
        assert!(minimum.disconnect_icon_only);
        assert_eq!(minimum.mcp_label_max, px(33.));
    }

    #[test]
    fn hidden_mcp_button_reserves_no_width() {
        let layout = |mcp| {
            SessionHeaderLayout::new(
                px(550.),
                px(380.),
                SECURITY,
                Some(px(130.)),
                mcp,
                px(83.),
                (Some(px(110.)), true),
                px(98.),
            )
        };
        assert!(layout(Some(px(60.))).terminal_icon_only);
        assert!(!layout(None).terminal_icon_only);
        assert!(!layout(None).disconnect_icon_only);
    }
}
