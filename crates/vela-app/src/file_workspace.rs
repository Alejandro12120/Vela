use std::{
    cell::Cell,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    Animation, AnimationExt, AnyElement, App, AppContext, ClickEvent, Div, Entity, FocusHandle,
    FontWeight, Stateful, Window, div, prelude::*, px,
};
use vela_core::{Session, config::Server};

use crate::{
    components::{
        button::{Variant, icon_text_button},
        motion,
    },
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

pub struct Panes {
    pub view: SessionView,
    pub terminal: Option<Entity<TerminalView>>,
    pub switched: Option<Instant>,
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
            view: SessionView::Files,
            terminal: None,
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

    fn body(&self, theme: Theme) -> AnyElement {
        let files = || {
            div()
                .size_full()
                .flex()
                .when(!theme.glassy, |body| body.bg(theme.panel))
                .child(self.left().clone())
                .child(div().w(px(1.)).flex_none().bg(theme.border))
                .child(self.remote.clone())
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

    pub fn render(
        &self,
        server: &Server,
        controls: (impl IntoElement, impl IntoElement, Option<AnyElement>, bool),
        theme: Theme,
        edit_header: impl IntoElement,
        edit_status: impl IntoElement,
        disconnect: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        let (sidebar_button, view_switch, external_terminal_button, compact) = controls;
        let identity = div()
            .flex_1()
            .min_w_0()
            .h(px(40.))
            .flex()
            .items_center()
            .gap_1()
            .child(sidebar_button)
            .child(view_switch)
            // The name keeps its natural width. `user@host` starts from zero
            // width, takes what is left and shrinks to 80 px before the name.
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
                    .min_w(px(80.))
                    .truncate()
                    .text_color(theme.secondary_text)
                    .child(format!("{}@{}", server.user, server.host)),
            );
        let actions = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_1()
            .child(
                icon_text_button(
                    "disconnect",
                    IconName::Unplug,
                    "Disconnect",
                    Variant::Secondary,
                    None,
                    theme,
                    disconnect,
                )
                .h(px(26.))
                .px_1(),
            )
            .child(edit_header)
            .children(external_terminal_button)
            .when(compact, |actions| actions.justify_end().pb_2());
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
                    .when(compact, |header| header.flex_col().gap_0())
                    .child(identity)
                    .child(actions),
            )
            .child(self.body(theme))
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
            .h(px(26.))
            .px_1()
            .gap_1()
        }))
}
