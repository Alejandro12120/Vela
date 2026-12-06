use std::{cell::Cell, rc::Rc};

use gpui::{
    Bounds, Context, FocusHandle, KeyDownEvent, MouseDownEvent, Pixels, Render, Role, ScrollHandle,
    SharedString, WeakEntity, Window, canvas, deferred, div, prelude::*, px,
};

use crate::{
    components::{
        button::{Variant, button},
        dropdown::{self, dropdown_item, dropdown_panel},
        modal,
    },
    icons::{IconName, icon},
    theme::Theme,
    workspace::{Connection, Workspace},
};

struct Choice {
    id: Option<String>,
    name: String,
    address: Option<String>,
}

struct Menu {
    choices: Vec<Choice>,
    focus: Vec<FocusHandle>,
    scroll: ScrollHandle,
}

impl Menu {
    fn focus(&self, index: usize, window: &mut Window, cx: &mut Context<LeftPicker>) {
        self.focus[index].focus(window, cx);
        self.scroll.scroll_to_item(index);
    }
}

pub struct LeftPicker {
    workspace: WeakEntity<Workspace>,
    owner: String,
    trigger: FocusHandle,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    menu: Option<Menu>,
    selected: Option<String>,
    name: SharedString,
    label: SharedString,
    connecting: bool,
}

impl LeftPicker {
    pub fn new(
        workspace: WeakEntity<Workspace>,
        owner: String,
        initial: &Workspace,
        cx: &mut Context<Self>,
    ) -> Self {
        let entity = workspace.upgrade();
        let mut picker = Self {
            workspace,
            owner,
            trigger: cx.focus_handle().tab_stop(true),
            bounds: Rc::default(),
            menu: None,
            selected: None,
            name: "Local".into(),
            label: "Local".into(),
            connecting: false,
        };
        picker.update_display(initial);
        if let Some(workspace) = entity {
            cx.observe(&workspace, |picker, workspace, cx| {
                if picker.update_display(workspace.read(cx)) || picker.menu.is_some() {
                    cx.notify();
                }
            })
            .detach();
        }
        picker
    }

    fn update_display(&mut self, workspace: &Workspace) -> bool {
        let selected = workspace.left_sources.get(&self.owner);
        let server =
            selected.and_then(|id| workspace.servers.iter().find(|server| &server.id == id));
        let connecting = selected
            .and_then(|id| workspace.connections.get(id))
            .is_some_and(|state| matches!(state, Connection::Connecting { .. }));
        let name = server.map_or(if connecting { "server" } else { "Local" }, |server| {
            server.display_name()
        });
        if self.selected.as_ref() == selected
            && self.name.as_ref() == name
            && self.connecting == connecting
        {
            return false;
        }
        self.selected = selected.cloned();
        self.name = name.to_owned().into();
        self.connecting = connecting;
        self.label = if connecting {
            format!("Connecting to {name}…").into()
        } else {
            self.name.clone()
        };
        true
    }

    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.is_some() {
            self.dismiss(true, window, cx);
            return;
        }
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let workspace = workspace.read(cx);
        let selected = workspace.left_sources.get(&self.owner);
        let mut choices = vec![Choice {
            id: None,
            name: "Local".into(),
            address: None,
        }];
        choices.extend(
            workspace
                .servers
                .iter()
                .filter(|server| server.id != self.owner)
                .map(|server| Choice {
                    id: Some(server.id.clone()),
                    name: server.display_name().to_owned(),
                    address: Some(format!("{}@{}", server.user, server.host)),
                }),
        );
        let current = choices
            .iter()
            .position(|choice| choice.id.as_ref() == selected)
            .unwrap_or(0);
        let menu = Menu {
            focus: choices.iter().map(|_| cx.focus_handle()).collect(),
            choices,
            scroll: ScrollHandle::new(),
        };
        menu.focus(current, window, cx);
        self.menu = Some(menu);
        cx.notify();
    }

    fn dismiss(&mut self, restore_focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        if restore_focus {
            self.trigger.focus(window, cx);
        }
        cx.notify();
    }

    fn select(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(choice) = self.menu.as_ref().and_then(|menu| menu.choices.get(index)) else {
            return;
        };
        let id = choice.id.clone();
        self.dismiss(true, window, cx);
        let _ = self.workspace.update(cx, |workspace, cx| {
            workspace.choose_left(&self.owner, id, window, cx);
        });
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = &self.menu else {
            return;
        };
        let current = menu
            .focus
            .iter()
            .position(|focus| focus.is_focused(window))
            .unwrap_or(0);
        let len = menu.focus.len();
        let next = match event.keystroke.key.as_str() {
            "down" => (current + 1) % len,
            "up" => (current + len - 1) % len,
            "home" => 0,
            "end" => len - 1,
            "enter" | "space" => {
                cx.stop_propagation();
                self.select(current, window, cx);
                return;
            }
            _ => return,
        };
        cx.stop_propagation();
        menu.focus(next, window, cx);
    }
}

impl Render for LeftPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self
            .menu
            .as_ref()
            .is_some_and(|menu| !menu.focus.iter().any(|handle| handle.is_focused(window)))
        {
            self.menu = None;
        }
        let selected = self.selected.as_ref();
        let label = self.label.clone();
        let theme = Theme::current(window, cx);
        let bounds = self.bounds.clone();
        div()
            .relative()
            .min_w_0()
            .max_w_full()
            .child(
                canvas(move |rect, _, _| bounds.set(rect), |_, _, _, _| {})
                    .absolute()
                    .inset_0(),
            )
            .child(
                button(
                    "left-source",
                    "",
                    Variant::Secondary,
                    theme,
                    cx.listener(|this, _, window, cx| this.open(window, cx)),
                )
                .track_focus(&self.trigger)
                .aria_label(format!("Left pane source: {label}"))
                .tooltip(crate::context_menu::tooltip(label.clone()))
                .h(px(22.))
                .max_w_full()
                .px_1()
                .gap_1()
                .child(div().min_w_0().truncate().child(label))
                .child(
                    icon(IconName::ChevronDown)
                        .flex_none()
                        .size(px(12.))
                        .text_color(theme.secondary_text),
                ),
            )
            .when_some(self.menu.as_ref(), |wrapper, menu| {
                let room = (window.viewport_size().height - px(100.)).clamp(px(28.), px(320.));
                let panel = dropdown_panel("left-source-menu", theme)
                    .role(Role::Menu)
                    .key_context("LeftSourceMenu")
                    .w(px(250.))
                    .max_h(room)
                    .track_scroll(&menu.scroll)
                    .on_key_down(cx.listener(Self::key_down))
                    .on_action(cx.listener(|this, _: &dropdown::Dismiss, window, cx| {
                        cx.stop_propagation();
                        this.dismiss(true, window, cx);
                    }))
                    .on_action(cx.listener(|this, _: &modal::Next, window, cx| {
                        cx.stop_propagation();
                        this.dismiss(true, window, cx);
                    }))
                    .on_action(cx.listener(|this, _: &modal::Previous, window, cx| {
                        cx.stop_propagation();
                        this.dismiss(true, window, cx);
                    }))
                    .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, window, cx| {
                        if !this.bounds.get().contains(&event.position) {
                            this.dismiss(false, window, cx);
                        }
                    }))
                    .children(menu.choices.iter().enumerate().map(|(index, choice)| {
                        dropdown_item(
                            ("left-source-option", index),
                            choice.name.clone(),
                            choice.id.as_ref() == selected,
                            &menu.focus[index],
                            theme,
                        )
                        .flex_none()
                        .when_some(choice.address.clone(), |row, address| {
                            row.child(
                                div()
                                    .max_w(px(132.))
                                    .truncate()
                                    .text_color(theme.secondary_text)
                                    .text_size(px(12.))
                                    .child(address),
                            )
                        })
                        .on_click(
                            cx.listener(move |this, _, window, cx| this.select(index, window, cx)),
                        )
                    }));
                wrapper.child(
                    deferred(
                        div()
                            .absolute()
                            .left_0()
                            .bottom(px(22. + dropdown::GAP))
                            .child(panel),
                    )
                    .with_priority(1),
                )
            })
    }
}
