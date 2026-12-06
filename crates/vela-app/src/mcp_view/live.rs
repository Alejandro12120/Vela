use std::{
    future::{Future, pending},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use gpui::{Focusable, Task, point};
use tokio::sync::{mpsc, oneshot};
use vela_core::Session;
#[cfg(any(test, feature = "dev"))]
use vela_mcp::executor::ApprovalPreview;
use vela_mcp::{ServerIdentity, config::ServerAvailability, ipc::socket_path};

use super::*;
use crate::{
    components::button::{icon_text_button, small_icon_text_button},
    file_workspace::{HEADER_BUTTON_CHROME, header_text_width},
    mcp_broker::{Activity, Answer, Approval, Backend, Broker, Reply, Status, UiRequest, Worker},
    mcp_model::{
        DiffLine, OperationKind, approval_text, classify_diff_line, decode_scope, operation_line,
        scope_label,
    },
    workspace::Connection,
};

#[derive(Default)]
pub(in crate::workspace) struct Live {
    broker: Broker,
    worker: Option<Worker>,
    bridge: Option<Task<()>>,
    popover: bool,
    filter: Filter,
    selected: Option<u64>,
    denial: Option<(u64, Entity<TextInput>, Option<FocusHandle>)>,
    /// The request whose approval panel is on screen, for the click guard.
    shown: Option<u64>,
    /// Whether the grant buttons of `shown` respond yet.
    armed: bool,
    guard: Option<Task<()>>,
    #[cfg(feature = "dev")]
    hold_guard: bool,
    #[cfg(feature = "dev")]
    preview: Option<Vec<oneshot::Receiver<Answer>>>,
}

/// After a request appears or the shown request changes, the grant buttons
/// ignore clicks for this long so a click aimed at something else, or at Deny,
/// can’t approve by accident.
const APPROVAL_GUARD: Duration = Duration::from_millis(700);

gpui::actions!(mcp_approval, [DenyRequest]);

impl Live {
    pub(in crate::workspace) fn stop(&mut self) -> impl Future<Output = ()> + use<> {
        self.bridge.take();
        let worker = self.worker.take();
        async {
            if let Some(worker) = worker {
                worker.shutdown().await;
            }
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Filter {
    #[default]
    All,
    Approved,
    Blocked,
    Rollback,
}

impl Filter {
    fn matches(self, row: &Activity) -> bool {
        match self {
            Self::All => true,
            Self::Approved => matches!(
                row.status,
                Status::Auto | Status::Approved | Status::Reverted
            ),
            Self::Blocked => matches!(row.status, Status::Blocked | Status::Denied),
            Self::Rollback => row.backup_id.is_some(),
        }
    }
}

impl Workspace {
    pub(in crate::workspace) fn sync_mcp_broker(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.quitting {
            return;
        }
        #[cfg(feature = "dev")]
        if self.dev_mcp_live(window, cx) {
            return;
        }
        let config = self.mcp.config().cloned().unwrap_or_default();
        let enabled = config.enabled;
        self.mcp_live.broker.configure(config);
        if let Some(worker) = &self.mcp_live.worker {
            worker.set_enabled(enabled);
            return;
        }
        if enabled {
            let path = if cfg!(test) {
                vela_mcp::ipc::test_socket_path(
                    self.dir.as_ref().expect("isolated test configuration"),
                )
            } else {
                socket_path(None).unwrap_or_default()
            };
            self.start_mcp_broker(path, window, cx);
        }
    }

    fn start_mcp_broker(&mut self, path: PathBuf, window: &Window, cx: &mut Context<Self>) {
        let (ui, mut requests) = mpsc::unbounded_channel();
        let broker = self.mcp_live.broker.clone();
        let mut updates = broker.subscribe();
        #[cfg(not(test))]
        let worker = Worker::start(broker.clone(), path, ui);
        #[cfg(test)]
        let worker = Worker::start_for_gpui_test(broker.clone(), path, ui);
        let worker = match worker {
            Ok(worker) => worker,
            Err(error) => {
                self.mcp.config_error = Some(format!("Couldn’t start the MCP server. {error}"));
                return;
            }
        };
        let executor = cx.background_executor().clone();
        self.mcp_live.worker = Some(worker);
        self.mcp_live.bridge = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                let ticking = {
                    let state = broker.state();
                    !state.pending().is_empty()
                        || state.jit.active_count(SystemTime::now()) > 0
                        || state
                            .conflict
                            .as_ref()
                            .is_some_and(|(until, _)| *until > Instant::now())
                };
                let request = tokio::select! {
                    request = requests.recv() => match request {
                        Some(request) => Some(request),
                        None => break,
                    },
                    change = updates.changed() => {
                        if change.is_err() { break; }
                        None
                    }
                    _ = async {
                        if ticking {
                            executor.timer(Duration::from_secs(1)).await;
                        } else {
                            pending::<()>().await;
                        }
                    } => None
                };
                if this
                    .update_in(cx, |this, window, cx| {
                        if let Some(request) = request {
                            this.mcp_request(request, window, cx);
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    fn mcp_backend(&self, cx: &Context<Self>) -> Backend {
        let mut backend = Backend {
            dir: self.dir.clone().unwrap_or_default(),
            edits: self.edits.rows().to_vec(),
            ..Backend::default()
        };
        for server in &self.servers {
            backend
                .labels
                .insert(server.id.clone(), server.display_name().to_owned());
            backend.servers.push((
                server.id.clone(),
                ServerIdentity {
                    host: server.host.clone(),
                    port: server.port,
                    user: server.user.clone(),
                },
            ));
        }
        for (id, connection) in &self.connections {
            if let Connection::Connected { session, panes } = connection {
                backend.sessions.insert(id.clone(), session.clone());
                if self.selected.as_ref() == Some(id)
                    && self.mcp.config().is_some_and(|config| {
                        config.share_ui_context
                            && config.servers.get(id).is_some_and(|server| {
                                server.availability != ServerAvailability::Disabled
                            })
                    })
                {
                    backend.context = Some((
                        id.clone(),
                        panes
                            .remote()
                            .read(cx)
                            .directory()
                            .to_string_lossy()
                            .into_owned(),
                    ));
                }
            }
        }
        backend
    }

    fn mcp_request(&mut self, request: UiRequest, window: &mut Window, cx: &mut Context<Self>) {
        match request {
            UiRequest::Backend(reply) => {
                let _ = reply.send(self.mcp_backend(cx));
            }
            UiRequest::Connect(id, reply) => self.connect_for_agent(id, reply, window, cx),
            UiRequest::Approval(item) => {
                if !window.is_window_active()
                    && self
                        .mcp_live
                        .broker
                        .state()
                        .pending()
                        .iter()
                        .any(|pending| pending.id == item.id)
                {
                    cx.background_executor()
                        .spawn(async move { notify_approval(&item) })
                        .detach();
                }
            }
            UiRequest::Refresh(id) => self.refresh_for_agent(&id, window, cx),
            UiRequest::SaveRule(id, rule, reply) => {
                if !reply.is_closed()
                    && self.mcp.config().is_some_and(|config| {
                        config.enabled
                            && config.servers.get(&id).is_some_and(|server| {
                                server.availability != ServerAvailability::Disabled
                            })
                    })
                {
                    self.save_mcp_with_reply(window, cx, false, Some(reply), |config| {
                        if let Some(policy) = config.servers.get_mut(&id)
                            && !policy.scoped_rules.contains(&rule)
                        {
                            policy.scoped_rules.push(rule);
                        }
                    });
                }
            }
        }
    }

    fn connect_for_agent(
        &mut self,
        id: String,
        mut reply: Reply<Option<Session>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if reply.is_closed() {
            return;
        }
        let joining = matches!(
            self.connections.get(&id),
            Some(Connection::Connecting { .. })
        );
        if !joining
            && !matches!(
                self.connections.get(&id),
                Some(Connection::Connected { .. })
            )
        {
            if !self.mcp.config().is_some_and(|config| {
                config.enabled
                    && config.servers.get(&id).is_some_and(|server| {
                        server.availability == ServerAvailability::OnDemandAsk
                    })
            }) {
                return;
            }
            self.connect(&id, window, cx);
        }
        let attempt = match self.connections.get(&id) {
            Some(Connection::Connecting { attempt, .. }) => *attempt,
            Some(Connection::Connected { session, .. }) => {
                let _ = reply.send(Some(session.clone()));
                return;
            }
            _ => return,
        };
        let (done, connected) = oneshot::channel();
        let id_for_observer = id.clone();
        let mut done = Some(done);
        let observer = cx.observe_self(move |this, _| {
            if matches!(this.connections.get(&id_for_observer), Some(Connection::Connecting { attempt: current, .. }) if *current == attempt) {
                return;
            }
            if let Some(done) = done.take() {
                let session = match this.connections.get(&id_for_observer) {
                    Some(Connection::Connected { session, .. }) => Some(session.clone()),
                    _ => None,
                };
                let _ = done.send(session);
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let _observer = observer;
            tokio::select! {
                biased;
                _ = reply.closed() => {
                    if !joining {
                        let _ = this.update_in(cx, |this, window, cx| {
                            if matches!(this.connections.get(&id), Some(Connection::Connecting { attempt: current, .. }) if *current == attempt) {
                                this.cancel_connect(&id, window, cx);
                            }
                        });
                    }
                }
                result = connected => { let _ = reply.send(result.ok().flatten()); }
            }
        }).detach();
    }

    fn refresh_for_agent(&self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Connection::Connected { panes, .. }) = self.connections.get(id) {
            panes
                .remote()
                .update(cx, |pane, cx| pane.refresh(window, cx));
        }
    }

    fn rollback_agent_change(&mut self, id: u64, window: &Window, cx: &mut Context<Self>) {
        let Some(worker) = &self.mcp_live.worker else {
            return;
        };
        let broker = self.mcp_live.broker.clone();
        let activity = {
            let mut state = broker.state();
            let Some(row) = state.history.iter_mut().find(|row| {
                row.id == id
                    && row.backup_id.is_some()
                    && row.status != Status::Reverted
                    && !row.restoring
            }) else {
                return;
            };
            row.restoring = true;
            row.clone()
        };
        let backend = self.mcp_backend(cx);
        let task = worker.runtime.spawn({
            let broker = broker.clone();
            let activity = activity.clone();
            async move { broker.restore(&activity, backend).await }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task
                .await
                .unwrap_or_else(|_| Err("The MCP server closed.".into()));
            let refresh = result.is_ok();
            broker.restored(activity.clone(), result);
            let _ = this.update_in(cx, |this, window, cx| {
                if refresh && let Some(id) = &activity.server_id {
                    this.refresh_for_agent(id, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(in crate::workspace) fn mcp_agent_header(
        &self,
        theme: Theme,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<(Stateful<Div>, Pixels)> {
        let state = self.mcp_live.broker.state();
        if !state.config.enabled {
            return None;
        }
        let count = state.pending().len();
        let temporary = state.jit.active_count(SystemTime::now());
        if count == 0 && temporary == 0 && state.agents.is_empty() && state.history.is_empty() {
            return None;
        }
        let count = (count > 0).then(|| count.to_string());
        let mut width = HEADER_BUTTON_CHROME + header_text_width(window, "Agents", 13.);
        if let Some(count) = &count {
            width += px(12. + 6.) + header_text_width(window, count, 12.);
        }
        if temporary > 0 {
            // Padding, clock icon and its gap, plus the button gap.
            width +=
                px(12. + 12. + 3. + 6.) + header_text_width(window, &temporary.to_string(), 12.);
        }
        Some((
            icon_text_button(
                "mcp-agents",
                IconName::Activity,
                "Agents",
                if self.mcp_live.popover {
                    Variant::Selected
                } else {
                    Variant::Secondary
                },
                None,
                theme,
                cx.listener(|this, _, _, cx| {
                    this.mcp_live.popover = !this.mcp_live.popover;
                    this.edits.popover = false;
                    cx.notify();
                }),
            )
            .h(px(26.))
            .px_1()
            .children(count.map(|count| pill(count, theme.warning, theme.warning_bg)))
            .children((temporary > 0).then(|| temporary_pill(temporary, theme))),
            width,
        ))
    }

    pub(in crate::workspace) fn dismiss_mcp_activity(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.mcp_live.popover) {
            cx.notify();
        }
    }

    pub(in crate::workspace) fn mcp_live_overlay(
        &mut self,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let queue = self.mcp_live.broker.state().pending();
        let index = queue
            .iter()
            .position(|item| Some(item.id) == self.mcp_live.selected)
            .unwrap_or(0);
        self.mcp_live.selected = queue.get(index).map(|item| item.id);
        if self
            .mcp_live
            .denial
            .as_ref()
            .is_some_and(|(id, _, _)| Some(*id) != self.mcp_live.selected)
        {
            self.close_mcp_denial(window, cx);
        }
        let hidden = !self.mcp_live.broker.state().config.enabled
            || self.dialog.is_some()
            || self.mcp.is_open();
        self.sync_approval_guard(
            (!hidden).then_some(self.mcp_live.selected).flatten(),
            window,
            cx,
        );
        let state = self.mcp_live.broker.state();
        if hidden {
            return None;
        }
        let activity = self
            .mcp_live
            .popover
            .then(|| self.agent_activity(&state, theme, window, cx));
        let approval =
            (!queue.is_empty()).then(|| self.approval_popup(&queue, index, theme, window, cx));
        let conflict = state
            .conflict
            .as_ref()
            .filter(|(until, _)| *until > Instant::now())
            .map(|(_, message)| {
                div()
                    .absolute()
                    .right(px(12.))
                    .when(approval.is_none(), |banner| banner.bottom(px(12.)))
                    .when(approval.is_some(), |banner| banner.top(px(94.)))
                    .w(px((f32::from(window.viewport_size().width) - 32.).min(456.)))
                    .flex()
                    .items_start()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded(px(8.))
                    .bg(theme.warning_bg)
                    .text_color(theme.warning)
                    .child(
                        div()
                            .flex_none()
                            .mt(px(2.))
                            .child(icon(IconName::Warning).text_color(theme.warning)),
                    )
                    .child(div().min_w_0().flex_1().child(short(message, 220)))
            });
        Some(
            div()
                .absolute()
                .inset_0()
                .children(conflict)
                .children(approval)
                .children(activity)
                .into_any_element(),
        )
    }

    /// Starts the click guard when a request becomes the visible one and
    /// re-arms it when the shown request changes.
    fn sync_approval_guard(
        &mut self,
        visible: Option<u64>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let live = &mut self.mcp_live;
        if live.shown == visible {
            return;
        }
        live.shown = visible;
        live.armed = false;
        live.guard = None;
        let Some(id) = visible else {
            return;
        };
        #[cfg(feature = "dev")]
        if live.hold_guard {
            return;
        }
        let executor = cx.background_executor().clone();
        live.guard = Some(cx.spawn_in(window, async move |this, cx| {
            executor.timer(APPROVAL_GUARD).await;
            let _ = this.update_in(cx, |this, _, cx| {
                if this.mcp_live.shown == Some(id) {
                    this.mcp_live.armed = true;
                    cx.notify();
                }
            });
        }));
    }

    fn deny_approval(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let reason = match &self.mcp_live.denial {
            Some((current, input, _)) if *current == id => {
                input.read(cx).value().chars().take(500).collect()
            }
            _ => String::new(),
        };
        self.mcp_live.broker.answer(id, Answer::Deny(reason));
        self.close_mcp_denial(window, cx);
        cx.notify();
    }

    fn approval_popup(
        &self,
        queue: &[Arc<Approval>],
        index: usize,
        theme: Theme,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let item = &queue[index];
        let count = queue.len();
        let id = item.id;
        let preview = &item.preview;
        let text = approval_text(preview, &item.server);
        let full_text: SharedString = text.tooltip_lines.join("\n").into();
        let operation = operation_line(&preview.operation, preview.scope_parameter.as_deref());
        let tone = if operation.danger {
            theme.danger
        } else {
            theme.text
        };
        let width = window.viewport_size().width.min(px(600.)) - px(24.);
        let can_grant = (!preview.paths.is_empty() || preview.command.is_some())
            && !preview.operation.starts_with("Connect via SSH");
        let armed = self.mcp_live.armed && self.mcp_live.shown == Some(id);
        // Neutral buttons with an icon and a label: none is the default action.
        let grant = |label: &'static str,
                     action: &'static str,
                     name: IconName,
                     answer: fn() -> Answer,
                     tooltip: &'static str| {
            let confirm = cx.listener(move |this, _, window, cx| {
                if !this.mcp_live.armed || this.mcp_live.shown != Some(id) {
                    return;
                }
                this.mcp_live.broker.answer(id, answer());
                this.close_mcp_denial(window, cx);
                cx.notify();
            });
            let button = if armed {
                icon_text_button(
                    action,
                    name,
                    label,
                    Variant::Secondary,
                    None,
                    theme,
                    confirm,
                )
            } else {
                // Dimmed and inert until the guard expires: no hover, no click.
                div()
                    .id(action)
                    .role(gpui::Role::Button)
                    .aria_description("Available in a moment")
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(6.))
                    .px_2()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(theme.control_border)
                    .bg(theme.panel)
                    .text_color(theme.text)
                    .font_weight(FontWeight::MEDIUM)
                    .opacity(0.5)
                    .child(icon(name).text_color(theme.text))
                    .child(label)
            };
            button
                .h(px(28.))
                .text_size(px(12.))
                .debug_selector(move || action.into())
                .tooltip(move |_, cx| cx.new(|_| Tooltip(tooltip.into())).into())
        };
        let deny = icon_text_button(
            "mcp-deny",
            IconName::Close,
            "Deny",
            Variant::Secondary,
            Some(theme.danger),
            theme,
            cx.listener(move |this, _, window, cx| this.deny_approval(id, window, cx)),
        )
        .h(px(28.))
        .text_size(px(12.))
        .debug_selector(|| "mcp-deny".into());
        let toggle_reason = cx.listener(move |this, _, window, cx| {
            let open = this
                .mcp_live
                .denial
                .as_ref()
                .is_some_and(|(current, _, _)| *current == id);
            this.close_mcp_denial(window, cx);
            if open {
                return;
            }
            let previous = window.focused(cx);
            let input = cx.new(|cx| {
                TextInput::new(
                    "",
                    "Optional reason for the agent",
                    "Optional reason for the agent",
                    false,
                    cx,
                )
                .compact()
            });
            input.read(cx).focus_handle(cx).focus(window, cx);
            this.mcp_live.denial = Some((id, input, previous));
            cx.notify();
        });
        let note = if preview.operation.starts_with("Connect via SSH") {
            "This opens an SSH connection in Vela."
        } else if !matches!(
            preview.operation.as_str(),
            "fs_patch" | "fs_write" | "fs_delete"
        ) || (preview.operation == "fs_delete" && preview.scope_parameter.is_some())
        {
            "This operation doesn’t create a backup."
        } else if !item.rollback
            || preview
                .warnings
                .iter()
                .any(|warning| warning.starts_with("FileExceedsRollbackLimit"))
        {
            "No backup will be created."
        } else {
            "Vela backs up the existing file if it’s within the size limit."
        };
        let code = preview.unified_diff.as_deref().or(text.command.as_deref());
        let header = div()
            .flex()
            .items_center()
            .gap_2()
            .min_w_0()
            .child(icon(IconName::Activity).text_color(theme.warning))
            .child(
                div()
                    .max_w(px(160.))
                    .min_w_0()
                    .font_weight(FontWeight::MEDIUM)
                    .truncate()
                    .child(short(&item.agent, 80)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(theme.secondary_text)
                    .child(format!("on {}", short(&item.server, 60))),
            )
            .when(count > 1, |header| {
                header.child(
                    div().flex().items_center().gap_1().children(
                        [
                            ((index + count - 1) % count, "Previous", IconName::ArrowLeft),
                            ((index + 1) % count, "Next", IconName::ArrowRight),
                        ]
                        .map(|(position, label, icon)| {
                            let target = queue[position].id;
                            small_icon_button(
                                label,
                                label,
                                icon,
                                Variant::Secondary,
                                theme,
                                cx.listener(move |this, _, window, cx| {
                                    this.close_mcp_denial(window, cx);
                                    this.mcp_live.selected = Some(target);
                                    cx.notify();
                                }),
                            )
                            .tooltip(crate::context_menu::tooltip(format!("{label} Request")))
                            .debug_selector(move || label.into())
                        })
                        .into_iter()
                        .enumerate()
                        .flat_map(|(position, button)| {
                            let number = (position == 0).then(|| {
                                div()
                                    .text_size(px(12.))
                                    .font_family(crate::theme::monospace())
                                    .child(format!("{} / {count}", index + 1))
                                    .into_any_element()
                            });
                            [Some(button.into_any_element()), number]
                                .into_iter()
                                .flatten()
                        }),
                    ),
                )
            });
        panel("mcp-approval", width, theme)
            .absolute()
            .right(px(12.))
            .bottom(px(12.))
            .p_3()
            .gap_2()
            .child(header)
            .child(
                div()
                    .id(("mcp-approval-operation", id))
                    .debug_selector(|| "mcp-approval-operation".into())
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .text_color(tone)
                    .font_weight(FontWeight::MEDIUM)
                    .child(icon(operation_icon(operation.kind)).flex_none().text_color(tone))
                    .child(div().min_w_0().flex_1().truncate().child(operation.text)),
            )
            .when(!text.targets.is_empty(), |panel| {
                panel.child(
                    div()
                        .id(("mcp-approval-target", id))
                        .debug_selector(|| "mcp-approval-target".into())
                        .flex()
                        .flex_col()
                        .when(!full_text.is_empty(), |row| {
                            with_approval_tooltip(row, full_text.clone())
                        })
                        .children(text.targets.iter().map(|line| {
                            div()
                                .flex()
                                .items_baseline()
                                .gap_2()
                                .min_w_0()
                                .text_size(px(12.))
                                .when_some(line.label, |row, label| {
                                    row.child(
                                        div()
                                            .flex_none()
                                            .w(px(32.))
                                            .text_color(theme.secondary_text)
                                            .child(label),
                                    )
                                })
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .truncate()
                                        .font_family(crate::theme::monospace())
                                        .child(middle(&line.value, 64)),
                                )
                        })),
                )
            })
            .when(!preview.warnings.is_empty(), |panel| {
                panel.child(div().flex().flex_wrap().gap_1().children(
                    preview.warnings.iter().take(8).map(|warning| {
                        if warning.contains("ContainsSudo") {
                            pill(warning_label(warning), theme.danger, theme.danger_bg)
                        } else {
                            pill(warning_label(warning), theme.warning, theme.warning_bg)
                        }
                    }),
                ))
            })
            .when_some(preview.agent_reason.as_ref(), |panel, reason| {
                panel.child(
                    div()
                        .text_color(theme.secondary_text)
                        .child(format!("“{}”", short(reason, 200))),
                )
            })
            .when(
                preview
                    .unified_diff
                    .as_ref()
                    .is_some_and(|diff| diff.lines().nth(160).is_some()),
                |panel| {
                    panel.child(
                        div()
                            .text_color(theme.warning)
                            .text_size(px(12.))
                            .child("Showing the first 160 lines."),
                    )
                },
            )
            .when_some(code, |panel, code| {
                let diff = preview.unified_diff.is_some();
                panel.child(
                    code_box(id, code, diff, theme)
                        .when(!diff, |box_| with_approval_tooltip(box_, full_text)),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .text_size(px(12.))
                    .text_color(theme.secondary_text)
                    .child(div().min_w_0().child(note))
                    .child(
                        div()
                            .flex_none()
                            .font_family(crate::theme::monospace())
                            .child(format!(
                                "Expires in {}",
                                countdown(item.deadline.saturating_duration_since(Instant::now()))
                            )),
                    ),
            )
            .child(match self.mcp_live.denial.as_ref() {
                Some((current, input, _)) if *current == id => div()
                    .key_context("McpDenial")
                    .on_action(cx.listener(move |this, _: &DenyRequest, window, cx| {
                        this.deny_approval(id, window, cx)
                    }))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(input.clone()))
                    .child(reason_toggle("Remove Reason", theme, toggle_reason))
                    .into_any_element(),
                _ => reason_toggle("Add Reason…", theme, toggle_reason)
                    .self_start()
                    .ml(px(-6.))
                    .into_any_element(),
            })
            .child(
                // Deny on the leading edge; the grants, which differ in
                // lifetime, are grouped on the trailing edge. When they don't
                // fit one row, the group wraps whole to a second row.
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x(px(12.))
                    .gap_y(px(8.))
                    .child(deny)
                    .child(
                        div()
                            .debug_selector(|| "mcp-approval-grants".into())
                            .ml_auto()
                            .flex()
                            .flex_wrap()
                            .justify_end()
                            .items_center()
                            .gap(px(6.))
                            .when(can_grant, |group| {
                                group
                                    .child(grant(
                                        "Always Allow",
                                        "mcp-save",
                                        IconName::Pin,
                                        || Answer::Save,
                                        "Saves a rule for this exact operation in the server’s MCP settings.",
                                    ))
                                    .child(grant(
                                        "Allow This for 15 Min",
                                        "mcp-session",
                                        IconName::Clock,
                                        || Answer::Session,
                                        "Allows this exact operation for 15 minutes.",
                                    ))
                            })
                            .child(grant(
                                "Allow Once",
                                "mcp-once",
                                IconName::Check,
                                || Answer::Once,
                                "Allows this call only.",
                            )),
                    ),
            )
            .into_any_element()
    }

    pub(in crate::workspace) fn close_mcp_denial(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((_, input, previous)) = self.mcp_live.denial.take() else {
            return false;
        };
        if input.read(cx).focus_handle(cx).is_focused(window)
            && let Some(previous) = previous
        {
            previous.focus(window, cx);
        }
        cx.notify();
        true
    }

    fn agent_activity(
        &self,
        state: &crate::mcp_broker::State,
        theme: Theme,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let mut agents = state
            .agents
            .values()
            .map(|agent| short(agent, 60))
            .collect::<Vec<_>>();
        agents.sort();
        let summary = if agents.is_empty() {
            "No agents connected".into()
        } else {
            format!("{} connected · {}", agents.len(), agents.join(", "))
        };
        let width = (window.viewport_size().width - px(24.)).min(px(620.));
        let heading = div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child("Agent Activity"),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.secondary_text)
                            .truncate()
                            .child(summary),
                    ),
            )
            .child(danger_button(
                "mcp-kill",
                "Disconnect Agents",
                theme,
                cx.listener(|this, _, window, cx| {
                    this.mcp_live.broker.kill();
                    this.close_mcp_denial(window, cx);
                    cx.notify();
                }),
            ));
        let filters = div().flex().gap_1().px_3().py_2().children(
            [
                (Filter::All, "All"),
                (Filter::Approved, "Approved"),
                (Filter::Blocked, "Blocked"),
                (Filter::Rollback, "With Backups"),
            ]
            .map(|(filter, label)| {
                small_button(
                    label,
                    label,
                    if filter == self.mcp_live.filter {
                        Variant::Selected
                    } else {
                        Variant::Secondary
                    },
                    theme,
                    cx.listener(move |this, _, _, cx| {
                        this.mcp_live.filter = filter;
                        cx.notify();
                    }),
                )
                .tooltip(crate::context_menu::tooltip(format!("{label} Request")))
                .debug_selector(move || label.into())
            }),
        );
        let rows = state
            .history
            .iter()
            .filter(|row| self.mcp_live.filter.matches(row))
            .collect::<Vec<_>>();
        let list = div()
            .id("mcp-activity-list")
            .max_h(px(340.))
            .overflow_y_scroll()
            .border_t_1()
            .border_color(theme.border)
            .when(rows.is_empty(), |list| {
                list.child(
                    div()
                        .p_3()
                        .text_color(theme.secondary_text)
                        .child("No matching activity"),
                )
            })
            .children(
                rows.into_iter()
                    .map(|row| self.activity_row(row, theme, cx)),
            );
        let content = panel("mcp-activity", width, theme)
            .absolute()
            .right(px(12.))
            .top(px(68.))
            .child(heading)
            .children(self.temporary_approvals(state, theme, cx))
            .child(filters)
            .child(list);
        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .id("mcp-activity-dismiss")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_click(cx.listener(|this, _, _, cx| this.dismiss_mcp_activity(cx))),
            )
            .child(content)
            .into_any_element()
    }

    fn temporary_approvals(
        &self,
        state: &crate::mcp_broker::State,
        theme: Theme,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let now = SystemTime::now();
        let grants = state.jit.active(now);
        if grants.is_empty() {
            return None;
        }
        let rows = grants.into_iter().map(|grant| {
            let id = grant.id;
            let parts = decode_scope(&grant.scope);
            let line = operation_line(&grant.action, parts.parameter.as_deref());
            let target = short(&scope_label(&grant.scope), 300);
            let server = self
                .servers
                .iter()
                .find(|server| server.id == grant.server_id)
                .map_or(grant.server_id.as_str(), |server| server.display_name());
            let server = short(server, 60);
            let remaining = grant.expires_at.duration_since(now).unwrap_or_default();
            let tooltip: SharedString = format!("{server} · {}\n{target}", line.text).into();
            div()
                .id(("mcp-grant", id))
                .flex()
                .items_center()
                .gap_2()
                .py_1()
                .min_h(px(40.))
                .child(
                    icon(operation_icon(line.kind))
                        .flex_none()
                        .text_color(theme.secondary_text),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().child(format!("{} · {server}", line.text)))
                        .child(
                            div()
                                .font_family(crate::theme::monospace())
                                .text_size(px(12.))
                                .text_color(theme.secondary_text)
                                .truncate()
                                .child(target),
                        ),
                )
                .child(
                    div()
                        .id(("mcp-grant-remaining", id))
                        .role(gpui::Role::Label)
                        .aria_label(format!("Expires in {}", countdown(remaining)))
                        .flex_none()
                        .font_family(crate::theme::monospace())
                        .text_size(px(12.))
                        .text_color(theme.secondary_text)
                        .child(countdown(remaining)),
                )
                .child(
                    small_button(
                        ("mcp-grant-revoke", id),
                        "Revoke",
                        Variant::Secondary,
                        theme,
                        cx.listener(move |this, _, _, cx| {
                            this.mcp_live.broker.revoke_grant(id);
                            cx.notify();
                        }),
                    )
                    .debug_selector(move || format!("mcp-grant-revoke-{id}"))
                    .aria_label(format!("Revoke {}", line.text)),
                )
                .tooltip(move |_, cx| cx.new(|_| Tooltip(tooltip.clone())).into())
        });
        Some(
            div()
                .debug_selector(|| "mcp-temporary-approvals".into())
                .px_3()
                .py_2()
                .border_t_1()
                .border_color(theme.border)
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .child("Temporary Approvals"),
                )
                .child(
                    div()
                        .id("mcp-temporary-approvals-list")
                        .max_h(px(160.))
                        .overflow_y_scroll()
                        .children(rows),
                )
                .into_any_element(),
        )
    }

    fn activity_row(&self, row: &Activity, theme: Theme, cx: &Context<Self>) -> AnyElement {
        let id = row.id;
        let (status, tone, bg) = match row.status {
            Status::Auto => ("Auto", theme.success, theme.hover),
            Status::Approved => ("Approved", theme.success, theme.hover),
            Status::Blocked => ("Blocked", theme.warning, theme.warning_bg),
            Status::Denied => ("Denied", theme.danger, theme.hover),
            Status::Expired => ("Expired", theme.secondary_text, theme.hover),
            Status::Cancelled => ("Canceled", theme.secondary_text, theme.hover),
            Status::Error => ("Error", theme.danger, theme.hover),
            Status::Reverted => ("Restored", theme.success, theme.hover),
        };
        let operation = if row.target.is_empty() {
            row.operation.clone()
        } else {
            format!("{} {}", row.operation, short(&row.target, 300))
        };
        let detail = [row.server.as_str(), row.detail.as_str()]
            .into_iter()
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        let restored = row.status == Status::Reverted;
        div()
            .id(("mcp-audit", id))
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .min_h(px(42.))
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_none()
                    .font_family(crate::theme::monospace())
                    .text_size(px(12.))
                    .text_color(theme.secondary_text)
                    .child(local_time(row.time)),
            )
            .child(
                div()
                    .w(px(76.))
                    .flex_none()
                    .truncate()
                    .child(short(&row.agent, 80)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .font_family(crate::theme::monospace())
                            .text_size(px(12.))
                            .truncate()
                            .child(operation.clone()),
                    )
                    .when(!detail.is_empty(), |column| {
                        column.child(
                            div()
                                .text_size(px(12.))
                                .text_color(theme.secondary_text)
                                .truncate()
                                .child(short(&detail, 240)),
                        )
                    }),
            )
            .child(pill(status.to_owned(), tone, bg))
            .when(row.backup_id.is_some(), |row_element| {
                if restored || row.restoring {
                    row_element.child(
                        div()
                            .flex_none()
                            .w(px(88.))
                            .text_center()
                            .text_size(px(12.))
                            .text_color(theme.secondary_text)
                            .child(if restored { "Restored" } else { "Restoring…" }),
                    )
                } else {
                    row_element.child(
                        small_icon_text_button(
                            ("mcp-revert", id),
                            IconName::RotateCcw,
                            "Restore",
                            Variant::Secondary,
                            theme,
                            cx.listener(move |this, _, window, cx| {
                                this.rollback_agent_change(id, window, cx)
                            }),
                        )
                        .w(px(88.)),
                    )
                }
            })
            .tooltip(move |_, cx| {
                cx.new(|_| Tooltip(format!("{operation} · {detail}").into()))
                    .into()
            })
            .into_any_element()
    }
}

fn panel(id: &'static str, width: gpui::Pixels, theme: Theme) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .w(width)
        .min_w_0()
        .flex()
        .flex_col()
        .rounded(px(12.))
        .occlude()
        .border_1()
        .border_color(theme.border)
        .bg(theme.raised)
        .text_size(px(13.))
        .text_color(theme.text)
        .line_height(px(18.))
        .shadow(vec![gpui::BoxShadow {
            color: theme.overlay,
            inset: false,
            offset: point(px(0.), px(4.)),
            blur_radius: px(16.),
            spread_radius: px(0.),
        }])
}

fn pill(label: String, color: gpui::Rgba, background: gpui::Rgba) -> Div {
    div()
        .flex_none()
        .px(px(6.))
        .rounded(px(999.))
        .bg(background)
        .text_color(color)
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .child(label)
}

/// A quiet text button for the optional denial reason.
fn reason_toggle(
    label: &'static str,
    theme: Theme,
    action: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id("mcp-add-reason")
        .debug_selector(|| "mcp-add-reason".into())
        .role(gpui::Role::Button)
        .aria_label(label)
        .tab_index(0)
        .flex_none()
        .flex()
        .items_center()
        .h(px(24.))
        .px(px(6.))
        .rounded(px(6.))
        .border_1()
        .border_color(gpui::transparent_black())
        .text_size(px(12.))
        .text_color(theme.secondary_text)
        .cursor_pointer()
        .hover(move |style| style.text_color(theme.text).bg(theme.hover))
        .focus_visible(move |style| style.border_color(theme.accent))
        .on_click(action)
        .child(label)
}

fn temporary_pill(count: usize, theme: Theme) -> Stateful<Div> {
    let label: SharedString = format!(
        "{count} temporary approval{} active",
        if count == 1 { "" } else { "s" }
    )
    .into();
    div()
        .id("mcp-temporary-count")
        .debug_selector(|| "mcp-temporary-count".into())
        .role(gpui::Role::Label)
        .aria_label(label.clone())
        .flex_none()
        .flex()
        .items_center()
        .gap(px(3.))
        .px(px(6.))
        .rounded(px(999.))
        .bg(theme.warning_bg)
        .text_color(theme.warning)
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .child(
            icon(IconName::Clock)
                .size(px(12.))
                .text_color(theme.warning),
        )
        .child(count.to_string())
        .tooltip(move |_, cx| cx.new(|_| Tooltip(label.clone())).into())
}

fn operation_icon(kind: OperationKind) -> IconName {
    match kind {
        OperationKind::List => IconName::FolderOpen,
        OperationKind::Stat | OperationKind::Read => IconName::FileText,
        OperationKind::Write | OperationKind::Edit => IconName::Pencil,
        OperationKind::CreateFolder => IconName::FolderPlus,
        OperationKind::Move => IconName::ArrowRight,
        OperationKind::Delete => IconName::Trash,
        OperationKind::Permissions => IconName::Lock,
        OperationKind::Upload => IconName::Upload,
        OperationKind::Download => IconName::Download,
        OperationKind::Command => IconName::SquareTerminal,
        OperationKind::Connect => IconName::Plug,
        OperationKind::Other => IconName::Activity,
    }
}

fn danger_button(
    id: &'static str,
    label: &'static str,
    theme: Theme,
    action: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    small_button(id, label, Variant::Secondary, theme, action)
        .debug_selector(move || id.into())
        .text_color(theme.danger)
}

fn with_approval_tooltip(row: Stateful<Div>, full_text: SharedString) -> Stateful<Div> {
    row.role(gpui::Role::Label)
        .aria_label(full_text.clone())
        .hoverable_tooltip(move |_, cx| cx.new(|_| Tooltip::wrapped(full_text.clone())).into())
}

fn code_box(id: u64, code: &str, diff: bool, theme: Theme) -> Stateful<Div> {
    let content = code
        .lines()
        .take(160)
        .map(|line| {
            let kind = if diff {
                classify_diff_line(line)
            } else {
                DiffLine::Context
            };
            let (color, bg) = match kind {
                DiffLine::Header => (theme.secondary_text, theme.panel),
                DiffLine::Added => (theme.success, theme.hover),
                DiffLine::Removed => (theme.danger, theme.hover),
                DiffLine::Context => (theme.text, theme.panel),
            };
            div()
                .px_2()
                .min_h(px(18.))
                .bg(bg)
                .text_color(color)
                .child(if diff {
                    short(line, 2048)
                } else {
                    line.to_owned()
                })
        })
        .collect::<Vec<_>>();
    div()
        .id(("mcp-approval-code", id))
        .max_h(px(144.))
        .overflow_y_scroll()
        .rounded(px(6.))
        .py_1()
        .border_1()
        .border_color(theme.border)
        .bg(theme.panel)
        .font_family(crate::theme::monospace())
        .text_size(px(12.))
        .children(content)
}

fn warning_label(warning: &str) -> String {
    let label = if warning.starts_with("OutOfScopePath") {
        let reason = warning
            .rsplit_once(r#", reason: ""#)
            .and_then(|(_, reason)| reason.strip_suffix(r#"" }"#));
        match reason {
            Some(vela_mcp::path::EMPTY_REMOTE_SCOPE_REASON) => "No allowed folders on this server",
            Some(vela_mcp::path::EMPTY_LOCAL_SCOPE_REASON) => "No allowed local folders",
            _ => "Path outside allowed folders",
        }
    } else if warning.contains("ContainsSudo") {
        "Uses sudo"
    } else if warning.contains("ShellChaining") {
        "Chains shell commands"
    } else if warning.contains("Redirection") {
        "Redirects input or output"
    } else if warning.contains("Subshell") {
        "Subshell"
    } else if warning.starts_with("FileExceedsRollbackLimit") {
        "Exceeds the backup limit"
    } else {
        warning
    };
    short(label, 48)
}

#[test]
fn long_paths_keep_their_start_and_end() {
    assert_eq!(middle("/srv/short", 64), "/srv/short");
    let path = format!("/home/{}final-name.tar.gz", "directory/".repeat(30));
    let shown = middle(&path, 64);
    assert_eq!(shown.chars().count(), 64);
    assert!(shown.starts_with("/home/directory/"));
    assert!(shown.ends_with("final-name.tar.gz"));
    assert!(shown.contains('…'));
}

#[test]
fn out_of_scope_warning_explains_an_empty_folder_scope() {
    use vela_mcp::path::{PathAccess, check_local_path, check_remote_path};

    let path = "/home/ContainsSudo";
    let local_path = if cfg!(windows) {
        r"C:\Users\ContainsSudo"
    } else {
        path
    };
    let warning = |access| {
        let PathAccess::OutsideScope { reason } = access else {
            panic!("expected an out of scope path");
        };
        format!(
            "{:?}",
            vela_mcp::PolicyWarning::OutOfScopePath {
                path: path.into(),
                reason,
            }
        )
    };
    assert_eq!(
        warning_label(&warning(check_remote_path(path, None, &[], &[]))),
        "No allowed folders on this server"
    );
    assert_eq!(
        warning_label(&warning(check_local_path(
            local_path,
            None,
            None,
            None,
            &[]
        ))),
        "No allowed local folders"
    );
    assert_eq!(
        warning_label(&warning(check_remote_path(
            path,
            None,
            &["/srv/**".into()],
            &[]
        ))),
        "Path outside allowed folders"
    );
}

fn countdown(duration: Duration) -> String {
    let seconds = duration.as_secs();
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn local_time(time: SystemTime) -> String {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as libc::time_t;
    let mut time = std::mem::MaybeUninit::<libc::tm>::uninit();
    // SAFETY: localtime_r writes a tm to a valid out pointer on success.
    unsafe {
        #[cfg(unix)]
        let failed = libc::localtime_r(&seconds, time.as_mut_ptr()).is_null();
        #[cfg(windows)]
        let failed = libc::localtime_s(time.as_mut_ptr(), &seconds) != 0;
        if failed {
            return "—".into();
        }
        let time = time.assume_init();
        format!("{:02}:{:02}:{:02}", time.tm_hour, time.tm_min, time.tm_sec)
    }
}

/// Keeps the start and the end of a long path, where the destination and the
/// file name are, and elides the middle.
fn middle(value: &str, max: usize) -> String {
    let count = value.chars().count();
    if count <= max {
        return value.to_owned();
    }
    let tail = max * 11 / 20;
    let head = max - tail - 1;
    let start: String = value.chars().take(head).collect();
    let end: String = value.chars().skip(count - tail).collect();
    format!("{start}…{end}")
}

fn short(value: &str, max: usize) -> String {
    let mut chars = value.chars();
    let mut output: String = chars
        .by_ref()
        .take(max)
        .map(|character| {
            if character.is_control()
                || matches!(character, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            {
                ' '
            } else {
                character
            }
        })
        .collect();
    if chars.next().is_some() {
        output.push('…');
    }
    output
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn notify_approval(item: &Approval) {
    // Keep command text, paths, diffs and reasons in Vela.
    let body = format!(
        "{} requests {} on {}",
        short(&item.agent, 50),
        short(&item.preview.operation, 40),
        short(&item.server, 50)
    );
    #[cfg(target_os = "linux")]
    let body = body
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let _ = notify_rust::Notification::new()
        .summary("Vela · MCP Approval")
        .body(&body)
        .show();
}

#[cfg(feature = "dev")]
impl Workspace {
    fn dev_mcp_live(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let mode = std::env::var("VELA_DEV_MCP_LIVE").unwrap_or_default();
        if !matches!(
            mode.as_str(),
            "patch" | "exec" | "upload" | "guard" | "delete" | "conflict" | "activity"
        ) || crate::dev::uses_default_config()
        {
            return false;
        }
        if self.mcp_live.preview.is_some() {
            return true;
        }
        let Some(server) = self.servers.first() else {
            return false;
        };
        let name = server.display_name().to_owned();
        let id = server.id.clone();
        let live = &mut self.mcp_live;
        let mut config = McpConfig {
            enabled: true,
            ..Default::default()
        };
        config.servers.insert(
            id.clone(),
            ServerMcpPolicy {
                availability: ServerAvailability::ConnectedOnly,
                profile_id: "supervised".into(),
                ..Default::default()
            },
        );
        live.broker.configure(config);
        {
            let mut state = live.broker.state();
            state.agents.insert(1, "Claude Code".into());
            state.agents.insert(2, "Codex".into());
        }
        let mut pending = Vec::new();
        let now = SystemTime::now();
        if mode == "guard" {
            live.hold_guard = true;
        }
        if matches!(mode.as_str(), "upload" | "guard") {
            let paths: Vec<String> = vec![
                "/home/alejandro/Documents/HomeAssistant/backups/2026-11-28/attachments/9e47c3a2d90e4e42a4639df1047ec8f7/nightly-backup/home-assistant-configuration.tar.gz".into(),
                "/srv/homeassistant/imports/maintenance/2026-11-28/configuration/archive/awaiting-validation/nightly-backup/home-assistant-configuration.tar.gz".into(),
            ];
            let warnings = paths
                .iter()
                .zip([
                    vela_mcp::path::EMPTY_LOCAL_SCOPE_REASON,
                    vela_mcp::path::EMPTY_REMOTE_SCOPE_REASON,
                ])
                .map(|(path, reason)| {
                    format!(
                        "{:?}",
                        vela_mcp::PolicyWarning::OutOfScopePath {
                            path: path.clone(),
                            reason: reason.into(),
                        }
                    )
                })
                .collect();
            let (_, receive) = live.broker.preview_approval(Approval {
                id: 0,
                agent: "Claude Code".into(),
                server: name.clone(),
                preview: ApprovalPreview {
                    operation: "transfer_upload".into(),
                    server_id: id.clone(),
                    paths,
                    agent_reason: Some("Upload the Home Assistant configuration archive.".into()),
                    warnings,
                    ..Default::default()
                },
                deadline: Instant::now() + Duration::from_secs(180),
                rollback: false,
            });
            pending.push(receive);
        }
        if mode == "delete" {
            let (_, receive) = live.broker.preview_approval(Approval {
                id: 0,
                agent: "Claude Code".into(),
                server: name.clone(),
                preview: ApprovalPreview {
                    operation: "fs_delete".into(),
                    server_id: id.clone(),
                    paths: vec!["/home/dev/projects/api/build".into()],
                    scope_parameter: Some("recursivo".into()),
                    agent_reason: Some("Remove the stale build output before rebuilding.".into()),
                    ..Default::default()
                },
                deadline: Instant::now() + Duration::from_secs(180),
                rollback: false,
            });
            pending.push(receive);
        }
        if matches!(mode.as_str(), "patch" | "exec") {
            let deadline = Instant::now() + Duration::from_secs(180);
            for (agent, preview) in [
                ("Claude Code", ApprovalPreview {
                    operation: "fs_patch".into(),
                    server_id: id.clone(),
                    paths: vec!["/etc/nginx/sites-available/api.conf".into()],
                    agent_reason: Some("Increase proxy_read_timeout to 60 seconds to prevent 504 errors.".into()),
                    unified_diff: Some("@@ -1,3 +1,3 @@\n location /api/ {\n-    proxy_read_timeout 15s;\n+    proxy_read_timeout 60s;\n }\n".into()),
                    ..Default::default()
                }),
                ("Codex", ApprovalPreview {
                    operation: "exec_command".into(),
                    server_id: id.clone(),
                    paths: vec!["/etc/nginx".into()],
                    command: Some("sudo nginx -t && sudo systemctl reload nginx".into()),
                    agent_reason: Some("Validate the configuration and reload Nginx.".into()),
                    warnings: vec!["ContainsSudo".into(), "ShellChaining".into()],
                    ..Default::default()
                }),
            ] {
                let (request, receive) = live.broker.preview_approval(Approval {
                    id: 0, agent: agent.into(), server: name.clone(), preview, deadline, rollback: true,
                });
                pending.push(receive);
                if mode == "exec" && agent == "Codex" {
                    live.selected = Some(request);
                    let input = cx.new(|cx| TextInput::new("Validate the syntax first", "Optional reason for the agent", "", false, cx).compact());
                    live.denial = Some((request, input, window.focused(cx)));
                }
            }
        }
        if matches!(mode.as_str(), "exec" | "activity") {
            let mut state = live.broker.state();
            for (action, scope, minutes) in [
                (
                    "fs_write",
                    serde_json::json!([["/srv/api/config.toml"], null, null]),
                    14,
                ),
                (
                    "exec_command",
                    serde_json::json!([
                        ["/etc/nginx"],
                        "sudo nginx -t && sudo systemctl reload nginx",
                        null
                    ]),
                    4,
                ),
            ] {
                state.jit.grant_scoped_allow(
                    &id,
                    action,
                    format!("exact:{scope}"),
                    now + Duration::from_secs(minutes * 60 + 35),
                );
            }
        }
        if mode == "activity" {
            live.popover = true;
        }
        if matches!(mode.as_str(), "conflict" | "activity") {
            for (index, agent, operation, target, status, detail, backup) in [
                (
                    1,
                    "Codex",
                    "exec_command",
                    "nginx -t",
                    Status::Auto,
                    "Exit code 0",
                    None,
                ),
                (
                    2,
                    "Claude Code",
                    "fs_write",
                    "/srv/api/config.toml",
                    Status::Blocked,
                    "Some edits haven’t been uploaded.",
                    None,
                ),
                (
                    3,
                    "Claude Code",
                    "fs_patch",
                    "/etc/nginx/sites-available/api.conf",
                    Status::Approved,
                    "4.2 KB backup",
                    Some("preview"),
                ),
            ] {
                live.broker.record(Activity {
                    id: index,
                    time: now - Duration::from_secs(70 - index * 15),
                    agent: agent.to_owned(),
                    server: name.clone(),
                    server_id: Some(id.clone()),
                    identity: None,
                    operation: operation.to_owned(),
                    target: target.to_owned(),
                    status,
                    detail: detail.to_owned(),
                    backup_id: backup.map(str::to_owned),
                    restoring: false,
                });
            }
            let mut state = live.broker.state();
            if mode == "activity" {
                state.conflict = None;
            } else if let Some((expiry, _)) = &mut state.conflict {
                *expiry = Instant::now() + Duration::from_secs(180);
            }
        }
        live.preview = Some(pending);
        true
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn notify_approval(_: &Approval) {}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::{
        fs::Permissions,
        os::unix::fs::{FileTypeExt, PermissionsExt},
    };

    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use vela_core::{Auth, config::Server};

    use super::*;

    fn server(dir: &std::path::Path) {
        crate::dev::TEST_CONFIG.with(|config| *config.borrow_mut() = Some(dir.to_owned()));
        vela_core::config::save(
            dir,
            vec![Server {
                id: "srv".into(),
                name: "API".into(),
                host: "fixture.invalid".into(),
                port: 22,
                user: "vela".into(),
                auth: Auth::Password,
                initial_remote_path: None,
                pinned: false,
            }],
        )
        .unwrap();
    }

    fn live_server() -> tempfile::TempDir {
        // IPC requires a private parent and a short Unix socket path.
        #[cfg(unix)]
        let dir = tempfile::Builder::new()
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in("/tmp")
            .unwrap();
        #[cfg(windows)]
        let dir = tempfile::Builder::new().tempdir().unwrap();
        server(dir.path());
        dir
    }

    fn fixture_config() -> McpConfig {
        McpConfig {
            enabled: true,
            servers: [(
                "srv".into(),
                ServerMcpPolicy {
                    availability: ServerAvailability::ConnectedOnly,
                    profile_id: "supervised".into(),
                    ..Default::default()
                },
            )]
            .into(),
            ..Default::default()
        }
    }

    /// Lets the click guard of a freshly shown request expire.
    fn arm(cx: &mut VisualTestContext) {
        cx.executor().advance_clock(APPROVAL_GUARD);
        cx.run_until_parked();
    }

    /// Selectors are `&'static str`; leaking a few bytes in a test is harmless.
    fn leak(selector: String) -> &'static str {
        Box::leak(selector.into_boxed_str())
    }

    fn click(selector: &'static str, cx: &mut VisualTestContext) {
        let position = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("No element {selector}"))
            .center();
        cx.simulate_click(position, Modifiers::none());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn saves_from_settings_publish_the_new_config_to_the_running_broker(cx: &mut TestAppContext) {
        let dir = live_server();
        let (workspace, cx) =
            cx.add_window_view(|window, cx| Workspace::new(None, None, None, window, cx));
        cx.run_until_parked();
        workspace.update_in(cx, |this, window, cx| {
            this.save_mcp(window, cx, false, |config| *config = fixture_config())
        });
        cx.run_until_parked();
        #[cfg(unix)]
        assert!(
            dir.path()
                .join("mcp.sock")
                .metadata()
                .expect("MCP listener socket")
                .file_type()
                .is_socket()
        );
        workspace.read_with(cx, |this, _| {
            assert!(this.mcp_live.worker.is_some());
            assert_eq!(this.mcp_live.broker.state().config, fixture_config());
        });
        workspace.update_in(cx, |this, window, cx| {
            this.save_mcp(window, cx, false, |config| {
                config.share_ui_context = true;
                config.approval_timeout_secs = 90;
                config.rollback.retention_hours = 12;
                config.servers.get_mut("srv").unwrap().availability =
                    ServerAvailability::OnDemandAsk;
            })
        });
        cx.run_until_parked();
        let config = vela_mcp::config::load(dir.path()).unwrap();
        assert_eq!(config.approval_timeout_secs, 90);
        assert!(config.share_ui_context);
        workspace.read_with(cx, |this, _| {
            assert_eq!(this.mcp_live.broker.state().config, config)
        });
    }

    struct WithEditor {
        workspace: Entity<Workspace>,
        editor: Entity<TextInput>,
    }

    impl gpui::Render for WithEditor {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(self.editor.clone())
                .child(div().flex_1().min_h_0().child(self.workspace.clone()))
        }
    }

    fn preview(broker: &Broker, target: &str) -> oneshot::Receiver<Answer> {
        let (_, reply) = broker.preview_approval(Approval {
            id: 0,
            agent: "Test agent".into(),
            server: "API".into(),
            deadline: Instant::now() + Duration::from_secs(180),
            rollback: true,
            preview: ApprovalPreview {
                server_id: "srv".into(),
                operation: "fs_write".into(),
                paths: vec![target.to_owned()],
                ..Default::default()
            },
        });
        reply
    }

    #[gpui::test]
    fn approvals_render_without_taking_keyboard_focus_and_queue_buttons_send_decisions(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        server(dir.path());
        cx.update(crate::components::text_input::bind_keys);
        let (root, cx) = cx.add_window_view(|window, cx| WithEditor {
            workspace: cx.new(|cx| Workspace::new(None, None, None, window, cx)),
            editor: cx.new(|cx| TextInput::new("local name", "Name", "", false, cx)),
        });
        let (workspace, editor) =
            root.read_with(cx, |root, _| (root.workspace.clone(), root.editor.clone()));
        let focus = editor.read_with(cx, |editor, cx| editor.focus_handle(cx));
        cx.update(|window, cx| focus.focus(window, cx));
        let broker = workspace.read_with(cx, |this, _| this.mcp_live.broker.clone());
        broker.configure(fixture_config());
        let mut first = preview(&broker, &format!("/tmp/{}first", "archive/".repeat(400)));
        let mut second = preview(&broker, "/tmp/second");
        workspace.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert!(cx.debug_bounds("mcp-approval").is_some());
        cx.update(|window, _| assert!(focus.is_focused(window)));
        let operation = cx.debug_bounds("mcp-approval-target").unwrap();
        cx.simulate_mouse_move(operation.center(), None, Modifiers::none());
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        let tooltip = cx
            .debug_bounds("tooltip")
            .expect("approval tooltip on hover");
        cx.update(|window, _| {
            assert!(focus.is_focused(window));
            assert!(tooltip.size.width <= px(480.));
            assert_eq!(tooltip.size.height, window.viewport_size().height * 0.5);
            assert!(tooltip.right() <= window.viewport_size().width);
            assert!(tooltip.bottom() <= window.viewport_size().height);
        });
        cx.simulate_mouse_move(point(px(0.), px(0.)), None, Modifiers::none());
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert!(cx.debug_bounds("tooltip").is_none());
        click("Next", cx);
        let second_id = broker.state().pending()[1].id;
        workspace.read_with(cx, |this, _| {
            assert_eq!(this.mcp_live.selected, Some(second_id))
        });
        arm(cx);
        click("mcp-session", cx);
        assert!(matches!(second.try_recv(), Ok(Answer::Session)));
        arm(cx);
        click("mcp-once", cx);
        assert!(matches!(first.try_recv(), Ok(Answer::Once)));

        let mut denied = preview(&broker, "/tmp/deny");
        let mut saved = preview(&broker, "/tmp/save");
        workspace.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        click("Next", cx);
        arm(cx);
        click("mcp-save", cx);
        assert!(matches!(saved.try_recv(), Ok(Answer::Save)));
        click("mcp-add-reason", cx);
        workspace.update_in(cx, |this, window, cx| {
            this.mcp_live
                .denial
                .as_ref()
                .unwrap()
                .1
                .update(cx, |input, cx| {
                    input.set_value("Wait for maintenance", window, cx);
                });
        });
        click("mcp-deny", cx);
        assert!(
            matches!(denied.try_recv(), Ok(Answer::Deny(reason)) if reason == "Wait for maintenance")
        );
        assert!(broker.state().pending().is_empty());
    }

    #[gpui::test]
    fn escape_closes_denial_reason_and_restores_focus(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        server(dir.path());
        cx.update(crate::workspace::bind_keys);
        cx.update(crate::components::text_input::bind_keys);
        let (workspace, cx) =
            cx.add_window_view(|window, cx| Workspace::new(None, None, None, window, cx));
        cx.run_until_parked();
        let broker = workspace.read_with(cx, |this, _| this.mcp_live.broker.clone());
        broker.configure(fixture_config());
        let mut request = preview(&broker, "/tmp/deny");
        workspace.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        let button = cx.debug_bounds("mcp-add-reason").unwrap().center();
        cx.simulate_mouse_down(button, gpui::MouseButton::Left, Modifiers::none());
        let previous = cx.update(|window, cx| window.focused(cx).unwrap());
        cx.simulate_mouse_up(button, gpui::MouseButton::Left, Modifiers::none());
        let input_focus = workspace.read_with(cx, |this, cx| {
            this.mcp_live
                .denial
                .as_ref()
                .unwrap()
                .1
                .read(cx)
                .focus_handle(cx)
        });
        cx.update(|window, _| assert!(input_focus.is_focused(window)));

        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        workspace.read_with(cx, |this, _| assert!(this.mcp_live.denial.is_none()));
        cx.update(|window, _| assert!(previous.is_focused(window)));
        assert!(cx.debug_bounds("mcp-add-reason").is_some());
        assert!(cx.debug_bounds("mcp-approval").is_some());
        assert!(matches!(
            request.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
    }

    #[gpui::test]
    fn approval_keeps_selected_request_and_draft_when_an_earlier_request_leaves(
        cx: &mut TestAppContext,
    ) {
        let dir = live_server();
        vela_mcp::config::save(dir.path(), &fixture_config()).unwrap();
        let (workspace, cx) =
            cx.add_window_view(|window, cx| Workspace::new(None, None, None, window, cx));
        cx.run_until_parked();
        let broker = workspace.read_with(cx, |this, _| {
            assert!(this.mcp_live.worker.is_some());
            this.mcp_live.broker.clone()
        });
        let _first = preview(&broker, "/tmp/a");
        let mut second = preview(&broker, "/tmp/b");
        let mut third = preview(&broker, "/tmp/c");
        let queue = broker.state().pending();
        cx.run_until_parked();
        click("Next", cx);
        click("mcp-add-reason", cx);
        let input = workspace.update_in(cx, |this, window, cx| {
            let (id, input, _) = this.mcp_live.denial.as_ref().unwrap();
            assert_eq!(*id, queue[1].id);
            input.update(cx, |input, cx| input.set_value("Wait", window, cx));
            input.clone()
        });

        broker.answer(queue[0].id, Answer::Deny(String::new()));
        cx.run_until_parked();
        workspace.read_with(cx, |this, cx| {
            assert_eq!(this.mcp_live.selected, Some(queue[1].id));
            assert_eq!(input.read(cx).value(), "Wait");
        });
        click("mcp-deny", cx);
        assert!(matches!(second.try_recv(), Ok(Answer::Deny(reason)) if reason == "Wait"));
        assert!(matches!(
            third.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        workspace.read_with(cx, |this, _| {
            assert_eq!(this.mcp_live.selected, Some(queue[2].id));
            assert!(this.mcp_live.denial.is_none());
        });
    }

    #[gpui::test]
    fn grant_buttons_ignore_clicks_until_the_guard_expires_but_deny_does_not(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        server(dir.path());
        let (workspace, cx) =
            cx.add_window_view(|window, cx| Workspace::new(None, None, None, window, cx));
        cx.run_until_parked();
        let broker = workspace.read_with(cx, |this, _| this.mcp_live.broker.clone());
        broker.configure(fixture_config());
        let mut first = preview(&broker, "/tmp/first");
        let mut second = preview(&broker, "/tmp/second");
        let mut third = preview(&broker, "/tmp/third");
        workspace.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();

        // A click on any grant right after the request appears does nothing.
        for selector in ["mcp-once", "mcp-session", "mcp-save"] {
            click(selector, cx);
        }
        assert!(matches!(
            first.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        cx.executor()
            .advance_clock(APPROVAL_GUARD - Duration::from_millis(1));
        cx.run_until_parked();
        click("mcp-once", cx);
        assert!(matches!(
            first.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        // Right at the deadline the same click approves.
        cx.executor().advance_clock(Duration::from_millis(1));
        cx.run_until_parked();
        click("mcp-once", cx);
        assert!(matches!(first.try_recv(), Ok(Answer::Once)));

        // The next request starts guarded again.
        click("mcp-once", cx);
        assert!(matches!(
            second.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        arm(cx);
        // Switching with Next re-arms the guard for the request that comes into view.
        click("Next", cx);
        click("mcp-once", cx);
        assert!(matches!(
            third.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        arm(cx);
        click("mcp-once", cx);
        assert!(matches!(third.try_recv(), Ok(Answer::Once)));

        // Deny answers at once, with no reason, while the guard is running.
        click("mcp-deny", cx);
        assert!(matches!(second.try_recv(), Ok(Answer::Deny(reason)) if reason.is_empty()));
        assert!(broker.state().pending().is_empty());
    }

    #[gpui::test]
    fn enter_outside_the_reason_field_approves_nothing_and_inside_it_denies(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        server(dir.path());
        cx.update(crate::workspace::bind_keys);
        cx.update(crate::components::text_input::bind_keys);
        let (workspace, cx) =
            cx.add_window_view(|window, cx| Workspace::new(None, None, None, window, cx));
        cx.run_until_parked();
        let broker = workspace.read_with(cx, |this, _| this.mcp_live.broker.clone());
        broker.configure(fixture_config());
        let mut request = preview(&broker, "/tmp/enter");
        workspace.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        arm(cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(matches!(
            request.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));

        click("mcp-add-reason", cx);
        workspace.update_in(cx, |this, window, cx| {
            this.mcp_live
                .denial
                .as_ref()
                .unwrap()
                .1
                .update(cx, |input, cx| input.set_value("Not now", window, cx));
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(matches!(request.try_recv(), Ok(Answer::Deny(reason)) if reason == "Not now"));
    }

    #[gpui::test]
    fn deny_sits_apart_on_the_leading_edge_and_grants_stay_grouped_when_wrapping(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        server(dir.path());
        let (workspace, cx) =
            cx.add_window_view(|window, cx| Workspace::new(None, None, None, window, cx));
        cx.run_until_parked();
        let broker = workspace.read_with(cx, |this, _| this.mcp_live.broker.clone());
        broker.configure(fixture_config());
        let _request = preview(&broker, "/tmp/layout");
        workspace.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        let bounds = |selector, cx: &mut VisualTestContext| cx.debug_bounds(selector).unwrap();
        let deny = bounds("mcp-deny", cx);
        let group = bounds("mcp-approval-grants", cx);
        let (save, session, once) = (
            bounds("mcp-save", cx),
            bounds("mcp-session", cx),
            bounds("mcp-once", cx),
        );
        assert_eq!(deny.size.height, px(28.));
        assert_eq!(once.size.height, px(28.));
        assert!(group.left() - deny.right() >= px(12.), "{deny:?} {group:?}");
        assert_eq!(deny.top(), save.top());
        // Always Allow, Allow This for 15 Min and Allow Once, with Allow Once last.
        assert!(save.right() + px(6.) <= session.left() + px(0.5));
        assert!(session.right() + px(6.) <= once.left() + px(0.5));
        let panel = bounds("mcp-approval", cx);
        assert!(once.right() <= panel.right());

        // In a narrow window the whole group moves to a second row, aligned to
        // the trailing edge, and never shares a row with Deny.
        cx.simulate_resize(gpui::size(px(420.), px(700.)));
        workspace.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        let (deny, group, once, panel) = (
            bounds("mcp-deny", cx),
            bounds("mcp-approval-grants", cx),
            bounds("mcp-once", cx),
            bounds("mcp-approval", cx),
        );
        assert!(group.top() >= deny.bottom(), "{deny:?} {group:?}");
        assert!(once.right() <= panel.right());
        assert!(panel.right() - once.right() < px(16.));
        assert!(group.left() >= panel.left());
    }

    #[gpui::test]
    fn activity_controls_filter_rows_and_list_and_revoke_temporary_approvals(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        server(dir.path());
        let (workspace, cx) =
            cx.add_window_view(|window, cx| Workspace::new(None, None, None, window, cx));
        cx.run_until_parked();
        let (broker, mut pending) = workspace.update(cx, |this, cx| {
            let broker = this.mcp_live.broker.clone();
            broker.configure(fixture_config());
            let pending = preview(&broker, "/tmp/kill");
            broker.record(Activity {
                id: 23,
                time: SystemTime::now(),
                agent: "Test agent".into(),
                server: "API".into(),
                server_id: Some("srv".into()),
                identity: None,
                operation: "fs_patch".into(),
                target: "/tmp/file".into(),
                status: Status::Blocked,
                detail: "Some edits haven’t been uploaded.".into(),
                backup_id: None,
                restoring: false,
            });
            this.mcp_live.popover = true;
            cx.notify();
            (broker, pending)
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("mcp-activity").is_some());
        click("Blocked", cx);
        workspace.read_with(cx, |this, _| {
            assert!(this.mcp_live.filter == Filter::Blocked)
        });
        let row = broker.state().history.front().unwrap().clone();
        assert!(Filter::Blocked.matches(&row));
        assert!(!Filter::Approved.matches(&row));
        assert!(!Filter::Rollback.matches(&row));
        assert!(broker.state().conflict.is_some());

        // Without temporary approvals neither the group nor the button badge exist.
        assert!(cx.debug_bounds("mcp-temporary-approvals").is_none());
        assert!(cx.debug_bounds("mcp-temporary-count").is_none());
        assert!(cx.debug_bounds("mcp-jit-revoke").is_none());

        let grant = |action: &str, scope: serde_json::Value, minutes: u64| {
            broker.state().jit.grant_scoped_allow(
                "srv",
                action,
                format!("exact:{scope}"),
                SystemTime::now() + Duration::from_secs(minutes * 60),
            )
        };
        let write = grant(
            "fs_write",
            serde_json::json!([["/srv/api/a.toml"], null, null]),
            14,
        );
        let command = grant(
            "exec_command",
            serde_json::json!([["/srv"], "systemctl reload nginx", null]),
            5,
        );
        workspace.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert!(cx.debug_bounds("mcp-temporary-approvals").is_some());
        assert!(cx.debug_bounds("mcp-temporary-count").is_some());
        assert!(
            cx.debug_bounds(leak(format!("mcp-grant-revoke-{write}")))
                .is_some()
        );

        click(leak(format!("mcp-grant-revoke-{command}")), cx);
        let now = SystemTime::now();
        assert_eq!(
            broker
                .state()
                .jit
                .active(now)
                .iter()
                .map(|grant| grant.id)
                .collect::<Vec<_>>(),
            [write]
        );
        click(leak(format!("mcp-grant-revoke-{write}")), cx);
        assert_eq!(broker.state().jit.active_count(SystemTime::now()), 0);
        assert!(cx.debug_bounds("mcp-temporary-approvals").is_none());
        assert!(cx.debug_bounds("mcp-temporary-count").is_none());

        grant(
            "fs_write",
            serde_json::json!([["/srv/api/b.toml"], null, null]),
            14,
        );
        workspace.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        click("mcp-kill", cx);
        assert!(matches!(
            pending.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        ));
        assert_eq!(broker.state().jit.active_count(SystemTime::now()), 0);
        assert!(
            broker
                .state()
                .history
                .iter()
                .any(|row| row.operation == "Disconnect Agents")
        );
    }
}
