use gpui::AppContext;
use vela_core::{run_script_command, shell_quote, terminal_start_command};

use crate::{
    file_workspace::{Panes, SessionView},
    pane::RunRemote,
    terminal::view::{Restart, RunTarget, TabChanged, TerminalView},
};

use super::{Connection, Context, Window, Workspace};
use crate::external_terminal::{self, ExternalTerminals};

/// Preserve the selected tab when another tab closes; otherwise prefer the
/// following neighbour, falling back to the previous one at the end.
fn remove_tab<T: Clone + PartialEq>(
    tabs: &mut Vec<T>,
    active: &mut Option<T>,
    tab: &T,
    view: &mut SessionView,
) -> Option<T> {
    let index = tabs.iter().position(|candidate| candidate == tab)?;
    let closed = tabs.remove(index);
    if active.as_ref() == Some(&closed) {
        *active = tabs.get(index.min(tabs.len().saturating_sub(1))).cloned();
    }
    if tabs.is_empty() {
        *view = SessionView::Files;
    }
    Some(closed)
}

fn cycle_tab<T: Clone + PartialEq>(tabs: &[T], active: &mut Option<T>, next: bool) {
    if tabs.is_empty() {
        return;
    }
    let index = tabs
        .iter()
        .position(|tab| Some(tab) == active.as_ref())
        .unwrap_or(0);
    let len = tabs.len();
    *active = Some(tabs[(index + if next { 1 } else { len - 1 }) % len].clone());
}

impl Workspace {
    pub(super) fn terminal_for(
        panes: &mut Panes,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Entity<TerminalView> {
        if let Some(terminal) = &panes.terminal {
            return terminal.clone();
        }
        Self::add_terminal(panes, id, window, cx)
    }

    pub(super) fn add_terminal(
        panes: &mut Panes,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Entity<TerminalView> {
        let terminal = cx.new(TerminalView::new);
        let number = panes.next_terminal;
        panes.next_terminal += 1;
        terminal.update(cx, |view, _| view.number = number);
        let server = id.to_owned();
        cx.subscribe_in(
            &terminal,
            window,
            move |this, terminal, _: &Restart, window, cx| {
                if let Some(Connection::Connected { panes, session }) =
                    this.connections.get(&server)
                {
                    let command = terminal_start_command(&vela_core::path::remote_text(
                        panes.remote().read(cx).directory(),
                    ));
                    terminal.update(cx, |view, cx| {
                        view.start(session.terminal_command(&command), window, cx);
                        view.focus(window, cx);
                    });
                }
            },
        )
        .detach();
        let server = id.to_owned();
        cx.subscribe_in(
            &terminal,
            window,
            move |this, terminal, _: &crate::terminal::view::Exited, window, cx| {
                this.close_terminal(&server, terminal, window, cx);
            },
        )
        .detach();
        cx.subscribe(&terminal, |_, _, _: &TabChanged, cx| cx.notify())
            .detach();
        panes.terminals.push(terminal.clone());
        // Newly inserted tabs have no measured child bounds yet. Seed the
        // offset; GPUI clamps it to the strip's actual scroll range.
        panes.terminal_scroll.set_offset(gpui::point(
            gpui::px(-180. * (panes.terminals.len() - 1) as f32),
            gpui::px(0.),
        ));
        panes.terminal = Some(terminal.clone());
        terminal
    }

    pub(super) fn new_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_page.is_open() || self.dialog.is_some() || self.quitting {
            return;
        }
        let Some(id) = self.selected.clone() else {
            return;
        };
        let Some(Connection::Connected { panes, session }) = self.connections.get_mut(&id) else {
            return;
        };
        if panes.view != SessionView::Terminal {
            return;
        }
        let terminal = Self::add_terminal(panes, &id, window, cx);
        let command = terminal_start_command(&vela_core::path::remote_text(
            panes.remote().read(cx).directory(),
        ));
        terminal.update(cx, |view, cx| {
            view.start(session.terminal_command(&command), window, cx)
        });
        panes.focus(window, cx);
        cx.notify();
    }

    /// Opens a new tab running `command` (a shell already in the chosen
    /// folder) and shows it, from the Files view or the Terminal view.
    pub(super) fn open_terminal_here(
        &mut self,
        id: &str,
        command: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings_page.is_open() || self.dialog.is_some() || self.quitting {
            return;
        }
        let Some(Connection::Connected { panes, session }) = self.connections.get_mut(id) else {
            return;
        };
        let terminal = Self::add_terminal(panes, id, window, cx);
        let ssh = session.terminal_command(command);
        terminal.update(cx, |view, cx| view.start(ssh, window, cx));
        self.switch_session_view(SessionView::Terminal, window, cx);
    }

    pub(super) fn close_terminal(
        &mut self,
        id: &str,
        terminal: &gpui::Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Connection::Connected { panes, .. }) = self.connections.get_mut(id) else {
            return;
        };
        let focus_terminal =
            panes.view == SessionView::Terminal && panes.terminal.as_ref() == Some(terminal);
        let Some(closed) = remove_tab(
            &mut panes.terminals,
            &mut panes.terminal,
            terminal,
            &mut panes.view,
        ) else {
            return;
        };
        if let Some(task) = closed.update(cx, |view, cx| view.stop(cx)) {
            task.detach();
        }
        if let Some(index) = panes
            .terminals
            .iter()
            .position(|tab| Some(tab) == panes.terminal.as_ref())
        {
            panes.terminal_scroll.scroll_to_item(index);
        }
        if panes.terminals.is_empty() {
            panes.view = SessionView::Files;
            panes.switched = None;
        }
        if focus_terminal
            && self.selected.as_deref() == Some(id)
            && !self.settings_page.is_open()
            && self.dialog.is_none()
        {
            panes.focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn cycle_terminal(
        &mut self,
        next: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings_page.is_open() || self.dialog.is_some() || self.quitting {
            return;
        }
        let Some(id) = &self.selected else { return };
        let Some(Connection::Connected { panes, .. }) = self.connections.get_mut(id) else {
            return;
        };
        if panes.view != SessionView::Terminal || panes.terminals.is_empty() {
            return;
        }
        cycle_tab(&panes.terminals, &mut panes.terminal, next);
        if let Some(index) = panes
            .terminals
            .iter()
            .position(|tab| Some(tab) == panes.terminal.as_ref())
        {
            panes.terminal_scroll.scroll_to_item(index);
        }
        panes.focus(window, cx);
        cx.notify();
    }

    pub(super) fn terminal_strip(
        &self,
        id: &str,
        theme: crate::theme::Theme,
        cx: &Context<Self>,
    ) -> Option<gpui::AnyElement> {
        use crate::components::button::tab_icon_button;
        use crate::icons::IconName;
        use gpui::{MouseButton, div, prelude::*, px};
        let Some(Connection::Connected { panes, .. }) = self.connections.get(id) else {
            return None;
        };
        if panes.view != SessionView::Terminal || panes.terminals.len() < 2 {
            return None;
        }
        let mut strip = div()
            .id("terminal-tabs-scroll")
            .flex_none()
            .w_full()
            .h(px(30.))
            .min_w_0()
            .flex()
            .items_center()
            .overflow_x_scroll()
            .track_scroll(&panes.terminal_scroll);
        for tab in &panes.terminals {
            let active = panes.terminal.as_ref() == Some(tab);
            let (background, foreground) = tab.read(cx).strip_colors(theme);
            let mut control_theme = theme;
            if active {
                control_theme.text = foreground;
                control_theme.secondary_text = foreground;
            }
            let server = id.to_owned();
            let selected = tab.clone();
            let close_server = id.to_owned();
            let closed = tab.clone();
            let middle_server = id.to_owned();
            let middle = tab.clone();
            let group: gpui::SharedString = format!("terminal-tab-{:?}", tab.entity_id()).into();
            strip = strip.child(
                div()
                    .id(("terminal-tab", tab.entity_id()))
                    .group(group.clone())
                    .h_full()
                    .w(px(180.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .text_size(px(12.))
                    .text_color(if active {
                        foreground
                    } else {
                        theme.secondary_text
                    })
                    .when(active, |item| item.bg(background).rounded_t(px(6.)))
                    .when(!active, |tab| {
                        tab.bg(theme.chrome(theme.panel))
                            .border_b_1()
                            .border_color(theme.border)
                            .hover(move |style| style.bg(theme.chrome(theme.hover)))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(Connection::Connected { panes, .. }) =
                            this.connections.get_mut(&server)
                        {
                            panes.terminal = Some(selected.clone());
                            panes.focus(window, cx);
                            cx.notify();
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.close_terminal(&middle_server, &middle, window, cx);
                        }),
                    )
                    .when(tab.read(cx).failed(), |tab| {
                        tab.child(div().text_color(theme.danger).child("•"))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(tab.read(cx).label()),
                    )
                    .child(
                        tab_icon_button(
                            ("close-terminal", tab.entity_id()),
                            "Close Terminal",
                            format!(
                                "Close Terminal · {}",
                                crate::keybindings::shortcut("⌘W", "Ctrl+⇧W")
                            ),
                            IconName::Close,
                            control_theme,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_terminal(&close_server, &closed, window, cx);
                            }),
                        )
                        .when(!active, |button| {
                            button
                                .opacity(0.)
                                .group_hover(group, |button| button.opacity(1.))
                        }),
                    ),
            );
        }
        // Tabs remain the first children so scroll_to_item(tab_index) is unchanged.
        strip = strip
            .child(
                div()
                    .h_full()
                    .flex_none()
                    .flex()
                    .items_center()
                    .px_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .bg(theme.chrome(theme.panel))
                    .child(tab_icon_button(
                        "add-terminal-tab",
                        "New Terminal",
                        format!(
                            "New Terminal · {}",
                            crate::keybindings::shortcut("⌘T", "Ctrl+⇧T")
                        ),
                        IconName::Plus,
                        theme,
                        cx.listener(|this, _, window, cx| this.new_terminal(window, cx)),
                    )),
            )
            .child(
                div()
                    .h_full()
                    .flex_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .bg(theme.chrome(theme.panel)),
            );
        Some(strip.into_any_element())
    }

    pub(super) fn switch_session_view(
        &mut self,
        view: SessionView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings_page.is_open() || self.dialog.is_some() || self.quitting {
            return;
        }
        let Some(id) = self.selected.as_deref() else {
            return;
        };
        let Some(Connection::Connected { panes, session }) = self.connections.get_mut(id) else {
            return;
        };
        if panes.view != view {
            panes.view = view;
            panes.switched = (!cx.reduce_motion()).then(std::time::Instant::now);
        }
        if view == SessionView::Terminal {
            let terminal = Self::terminal_for(panes, id, window, cx);
            if !terminal.read(cx).started() {
                let command = terminal_start_command(&vela_core::path::remote_text(
                    panes.remote().read(cx).directory(),
                ));
                let ssh = session.terminal_command(&command);
                terminal.update(cx, |terminal, cx| terminal.start(ssh, window, cx));
            }
        }
        panes.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn select_session(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.close_settings(window, cx);
        self.select(id);
        if let Some(Connection::Connected { panes, .. }) = self.connections.get(id) {
            panes.focus(window, cx);
        }
    }

    pub(super) fn run_remote(
        &mut self,
        id: &str,
        run: &RunRemote,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Connection::Connected { panes, session }) = self.connections.get_mut(id) else {
            return;
        };
        let command = match run_script_command(&run.directory, &run.name, run.executable) {
            Ok(command) => command,
            Err(error) => {
                panes
                    .remote()
                    .update(cx, |pane, cx| pane.report_error(error.to_string(), cx));
                return;
            }
        };
        let mut terminal = Self::terminal_for(panes, id, window, cx);
        let target = terminal.read(cx).run_target();
        if target == RunTarget::NewTab {
            terminal = Self::add_terminal(panes, id, window, cx);
        }
        let runner = if run.executable { "" } else { "sh " };
        if target != RunTarget::Prompt {
            let ssh = session.terminal_command(&command);
            terminal.update(cx, |terminal, cx| terminal.start(ssh, window, cx));
        } else {
            let error = if run
                .directory
                .chars()
                .chain(run.name.chars())
                .any(char::is_control)
            {
                Some(format!(
                    "The filename contains control characters. Use “{}”.",
                    external_terminal::action_label("Run", ExternalTerminals::selected(cx)),
                ))
            } else {
                None
            };
            if let Some(error) = error {
                panes
                    .remote()
                    .update(cx, |pane, cx| pane.report_error(error, cx));
                return;
            }
            let command = format!(
                "cd -- {} && {runner}{}\r",
                shell_quote(&run.directory),
                shell_quote(&format!("./{}", run.name)),
            );
            terminal.update(cx, |terminal, _| terminal.command(command));
        }
        self.switch_session_view(SessionView::Terminal, window, cx);
    }

    pub(super) fn open_in_external_terminal(&self, window: &Window, cx: &mut Context<Self>) {
        let Some(id) = &self.selected else { return };
        let Some(Connection::Connected { panes, session }) = self.connections.get(id) else {
            return;
        };
        let command = terminal_start_command(&vela_core::path::remote_text(
            panes.remote().read(cx).directory(),
        ));
        let ssh = session.terminal_command(&command);
        let terminal = panes.terminal.as_ref().map(gpui::Entity::downgrade);
        let external = ExternalTerminals::selected(cx).cloned();
        let result = cx
            .background_executor()
            .spawn(async move { external_terminal::launch(external, &ssh).await });
        cx.spawn_in(window, async move |_, cx| {
            if let Err(error) = result.await
                && let Some(terminal) = terminal
            {
                let _ =
                    terminal.update(cx, |terminal, cx| terminal.external_launch_error(error, cx));
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_tabs_keeps_selection_or_focuses_adjacent() {
        let mut tabs = vec![1, 2, 3, 4];
        let mut active = Some(2);
        let mut view = SessionView::Terminal;
        assert_eq!(remove_tab(&mut tabs, &mut active, &4, &mut view), Some(4));
        assert_eq!(active, Some(2));
        remove_tab(&mut tabs, &mut active, &2, &mut view);
        assert_eq!(active, Some(3));
        remove_tab(&mut tabs, &mut active, &3, &mut view);
        assert_eq!(active, Some(1));
        remove_tab(&mut tabs, &mut active, &1, &mut view);
        assert!(tabs.is_empty());
        assert_eq!(active, None);
        assert!(view == SessionView::Files);
        assert_eq!(remove_tab(&mut tabs, &mut active, &1, &mut view), None);
    }

    #[test]
    fn cycling_wraps_and_servers_keep_independent_selections() {
        let a = vec![1, 2, 3];
        let b = vec![4, 5];
        let mut active_a = Some(1);
        let mut active_b = Some(4);
        cycle_tab(&a, &mut active_a, false);
        assert_eq!(active_a, Some(3));
        cycle_tab(&a, &mut active_a, true);
        assert_eq!(active_a, Some(1));
        cycle_tab(&b, &mut active_b, true);
        assert_eq!(active_b, Some(5));
        assert_eq!(active_a, Some(1));
        cycle_tab::<i32>(&[], &mut None, true);
    }
}
