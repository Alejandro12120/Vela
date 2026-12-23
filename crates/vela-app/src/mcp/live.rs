//! What agents do while Vela runs: the broker's worker, the approval requests
//! with their click guard, the denial reason, the Edits warning, and the Agents
//! button with its activity popover.

use std::{
    cell::Cell,
    future::pending,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

use rune::{
    Color, Cx, El, Key, Side, Spring, TextEdit, TextStyle, Transition, Tx, col, el, row, text,
};
use tokio::sync::{mpsc, oneshot};
use vela_core::Session;
use vela_mcp::{ServerIdentity, config::ServerAvailability};
use vela_mcp_host::{
    broker::{
        Activity, Answer, Approval, Backend, Broker, Reply, State, Status, UiRequest, Worker,
    },
    model::{
        DiffLine, OperationKind, approval_text, classify_diff_line, decode_scope, operation_line,
        scope_label,
    },
    notify::notify_approval,
    text::{Filter, countdown, local_time, middle, short, warning_label},
};

use super::{Event, muted, small, small_danger, with_tip};
use crate::{
    App,
    components::{
        button::{self, ButtonStyle, Variant, small_icon_text_button},
        motion,
        text_input::{self, Edits as _},
    },
    details::{HEADER_BUTTON_CHROME, label_width},
    icons::{IconName, icon, sized},
    settings::focused_field,
    theme::{Theme, type_},
    workspace::{self, Connection, Workspace},
};

/// After a request appears or the shown request changes, the grant buttons
/// do nothing for this long, so a click or key aimed at something else, or at
/// Deny, can’t approve by accident.
pub const APPROVAL_GUARD: Duration = Duration::from_millis(700);
/// Tests end it with [`Live::expire_guard`], so a slow machine can't.
const GUARD: Duration = if cfg!(test) {
    Duration::from_secs(3600)
} else {
    APPROVAL_GUARD
};

pub const OVERLAY: &str = "mcp-live";
pub const APPROVAL: &str = "mcp-approval";
pub const OPERATION: &str = "mcp-approval-operation";
pub const TARGET: &str = "mcp-approval-target";
pub const CODE: &str = "mcp-approval-code";
pub const GRANTS: &str = "mcp-approval-grants";
pub const PREVIOUS: &str = "mcp-previous-request";
pub const NEXT: &str = "mcp-next-request";
pub const REASON: &str = "mcp-reason";
pub const ADD_REASON: &str = "mcp-add-reason";
pub const CONFLICT: &str = "mcp-conflict";
pub const AGENTS: &str = "mcp-agents";
pub const ACTIVITY: &str = "mcp-activity";
pub const ACTIVITY_DISMISS: &str = "mcp-activity-dismiss";
pub const KILL: &str = "mcp-kill";
pub const TEMPORARY: &str = "mcp-temporary-approvals";
pub const TEMPORARY_COUNT: &str = "mcp-temporary-count";

/// The buttons that allow a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grant {
    Save,
    Session,
    Once,
}

impl Grant {
    /// The button's key. It holds the request, so a press that starts on one
    /// request can't end on the next, and the guard's inert button is another
    /// element, so one that starts during the guard can't end after it.
    pub fn key(self, id: u64, armed: bool) -> String {
        let name = match self {
            Self::Save => "mcp-save",
            Self::Session => "mcp-session",
            Self::Once => "mcp-once",
        };
        let state = if armed { "" } else { "/guarded" };
        format!("{name}/{id}{state}")
    }

    fn answer(self) -> Answer {
        match self {
            Self::Save => Answer::Save,
            Self::Session => Answer::Session,
            Self::Once => Answer::Once,
        }
    }
}

pub fn deny_key(id: u64) -> String {
    format!("mcp-deny/{id}")
}

pub fn filter_key(filter: Filter) -> &'static str {
    match filter {
        Filter::All => "mcp-filter/all",
        Filter::Approved => "mcp-filter/approved",
        Filter::Blocked => "mcp-filter/blocked",
        Filter::Rollback => "mcp-filter/backups",
    }
}

pub fn activity_key(id: u64) -> String {
    format!("mcp-audit/{id}")
}

pub fn restore_key(id: u64) -> String {
    format!("mcp-revert/{id}")
}

pub fn revoke_key(id: u64) -> String {
    format!("mcp-grant-revoke/{id}")
}

/// The optional reason for denying a request, while its field is open.
struct Denial {
    request: u64,
    edit: TextEdit,
    previous_focus: Option<String>,
}

/// An agent waiting for a connection attempt to end.
struct Waiting {
    id: String,
    attempt: u64,
    done: oneshot::Sender<Option<Session>>,
}

#[derive(Default)]
pub struct Live {
    pub broker: Broker,
    worker: Option<Worker>,
    /// Vela is closing: the worker doesn't start again.
    stopped: bool,
    pub popover: bool,
    filter: Filter,
    selected: Option<u64>,
    denial: Option<Denial>,
    /// The request the last frame drew.
    drawn: Cell<Option<u64>>,
    /// Another request was on screen just before that one.
    replaced: Cell<bool>,
    /// The request on screen, for the guard.
    shown: Option<u64>,
    /// Whether the grant buttons of `shown` respond yet.
    armed: bool,
    guard: Option<Instant>,
    /// Guards for [`APPROVAL_GUARD`] in a test too.
    #[cfg(test)]
    pub real_guard: bool,
    waiting: Vec<Waiting>,
    #[cfg(feature = "dev")]
    hold_guard: bool,
    #[cfg(feature = "dev")]
    preview: Option<Vec<oneshot::Receiver<Answer>>>,
}

impl Live {
    /// Closes the agents' connections and cancels what they were waiting for,
    /// approvals included. The worker ends on its own thread; the receiver
    /// answers when it has.
    pub fn stop(&mut self) -> std::sync::mpsc::Receiver<()> {
        let (done, ended) = std::sync::mpsc::channel();
        self.stopped = true;
        self.waiting.clear();
        if let Some(worker) = self.worker.take() {
            std::thread::spawn(move || {
                crate::worker::block_on(worker.shutdown());
                let _ = done.send(());
            });
        }
        ended
    }

    /// Whether the grant buttons of `id` respond.
    pub fn armed(&self, id: u64) -> bool {
        self.armed && self.shown == Some(id)
    }

    fn guard_time(&self) -> Duration {
        #[cfg(test)]
        if self.real_guard {
            return APPROVAL_GUARD;
        }
        GUARD
    }

    #[cfg(test)]
    pub fn denial_open(&self) -> bool {
        self.denial.is_some()
    }

    pub fn reason(&mut self) -> Option<&mut TextEdit> {
        self.denial.as_mut().map(|denial| &mut denial.edit)
    }

    #[cfg(test)]
    pub fn selected(&self) -> Option<u64> {
        self.selected
    }

    /// The request to show: the selected one, or else the first.
    fn current(&self, queue: &[Arc<Approval>]) -> usize {
        queue
            .iter()
            .position(|item| Some(item.id) == self.selected)
            .unwrap_or(0)
    }

    /// Ends the wait of the click guard, for tests.
    #[cfg(test)]
    pub fn expire_guard(&mut self) {
        if self.guard.is_some() {
            self.guard = Some(Instant::now());
        }
    }
}

impl Workspace {
    /// Hands the configuration in mcp.toml to the broker, and starts its
    /// worker the first time MCP is on.
    pub(super) fn sync_mcp_broker(&mut self, tx: &mut Tx) {
        if self.quitting || self.mcp_live.stopped {
            return;
        }
        #[cfg(feature = "dev")]
        if self.dev_mcp_live(tx) {
            return;
        }
        let _ = &tx;
        let config = self.mcp.config().cloned().unwrap_or_default();
        let enabled = config.enabled;
        self.mcp_live.broker.configure(config);
        if let Some(worker) = &self.mcp_live.worker {
            worker.set_enabled(enabled);
            return;
        }
        if enabled {
            #[cfg(test)]
            let path = vela_mcp::ipc::test_socket_path(
                self.dir.as_ref().expect("isolated test configuration"),
            );
            #[cfg(not(test))]
            let path = vela_mcp::ipc::socket_path(None).unwrap_or_default();
            self.start_mcp_broker(path);
        }
    }

    fn start_mcp_broker(&mut self, path: PathBuf) {
        let (ui, mut requests) = mpsc::unbounded_channel();
        let broker = self.mcp_live.broker.clone();
        let mut updates = broker.subscribe();
        let worker = match Worker::start(broker.clone(), path, ui) {
            Ok(worker) => worker,
            Err(error) => {
                self.mcp.config_error = Some(format!("Couldn’t start the MCP server. {error}"));
                return;
            }
        };
        let inbox = self.inbox.clone();
        let send = move |event| inbox.push(workspace::Event::Mcp(Box::new(event)));
        worker.runtime.spawn(async move {
            loop {
                // Countdowns show seconds.
                let ticking = {
                    let state = broker.state();
                    !state.pending().is_empty()
                        || state.jit.active_count(SystemTime::now()) > 0
                        || state
                            .conflict
                            .as_ref()
                            .is_some_and(|(until, _)| *until > Instant::now())
                };
                let event = tokio::select! {
                    request = requests.recv() => match request {
                        Some(request) => Event::Request(request),
                        None => break,
                    },
                    change = updates.changed() => {
                        if change.is_err() {
                            break;
                        }
                        Event::Live
                    }
                    () = async {
                        if ticking {
                            tokio::time::sleep(Duration::from_secs(1)).await;
                        } else {
                            pending::<()>().await;
                        }
                    } => Event::Live,
                };
                send(event);
            }
        });
        self.mcp_live.worker = Some(worker);
    }

    fn mcp_backend(&self) -> Backend {
        let mut backend = Backend {
            dir: self.dir.clone().unwrap_or_default(),
            edits: self.edits.rows.clone(),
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
            if let Connection::Connected { session, files, .. } = connection {
                backend.sessions.insert(id.clone(), session.clone());
                if self.selected.as_ref() == Some(id)
                    && let Some(remote) = &files.remote
                    && self.mcp.config().is_some_and(|config| {
                        config.share_ui_context
                            && config.servers.get(id).is_some_and(|server| {
                                server.availability != ServerAvailability::Disabled
                            })
                    })
                {
                    backend.context = Some((
                        id.clone(),
                        vela_core::path::remote_text(remote.directory()).into_owned(),
                    ));
                }
            }
        }
        backend
    }

    pub(super) fn mcp_request(&mut self, request: UiRequest, tx: &mut Tx) {
        match request {
            UiRequest::Backend(reply) => {
                let _ = reply.send(self.mcp_backend());
            }
            UiRequest::Connect(id, reply) => self.connect_for_agent(id, reply, tx),
            UiRequest::Approval(item) => {
                if !self.window_active
                    && self
                        .mcp_live
                        .broker
                        .state()
                        .pending()
                        .iter()
                        .any(|pending| pending.id == item.id)
                {
                    self.inbox.spawn("mcp-notify", move || {
                        notify_approval(&item);
                        workspace::Event::Tick
                    });
                }
            }
            UiRequest::Refresh(id) => self.refresh_for_agent(&id),
            UiRequest::SaveRule(id, rule, reply) => {
                if !reply.is_closed()
                    && self.mcp.config().is_some_and(|config| {
                        config.enabled
                            && config.servers.get(&id).is_some_and(|server| {
                                server.availability != ServerAvailability::Disabled
                            })
                    })
                {
                    self.save_mcp_with_reply(false, Some(reply), tx, |config| {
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

    /// Answers with the server's session. Only a server that agents may
    /// connect on demand starts a new connection; an attempt the user already
    /// started is joined.
    fn connect_for_agent(&mut self, id: String, mut reply: Reply<Option<Session>>, tx: &mut Tx) {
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
            self.connect(&id, tx);
        }
        let attempt = match self.connections.get(&id) {
            Some(Connection::Connecting { attempt, .. }) => *attempt,
            Some(Connection::Connected { session, .. }) => {
                let _ = reply.send(Some(session.clone()));
                return;
            }
            _ => return,
        };
        let Some(worker) = &self.mcp_live.worker else {
            return;
        };
        let (done, connected) = oneshot::channel();
        self.mcp_live.waiting.push(Waiting {
            id: id.clone(),
            attempt,
            done,
        });
        let inbox = self.inbox.clone();
        worker.runtime.spawn(async move {
            tokio::select! {
                biased;
                () = reply.closed() => {
                    if !joining {
                        inbox.push(workspace::Event::Mcp(Box::new(Event::ConnectAbandoned {
                            id,
                            attempt,
                        })));
                    }
                }
                result = connected => {
                    let _ = reply.send(result.ok().flatten());
                }
            }
        });
    }

    /// Cancels the attempt an agent started and no longer waits for.
    pub(super) fn abandon_agent_connect(&mut self, id: &str, attempt: u64, tx: &mut Tx) {
        if self.connecting(id, attempt) {
            self.cancel_connect(id, tx);
        }
    }

    fn connecting(&self, id: &str, attempt: u64) -> bool {
        matches!(
            self.connections.get(id),
            Some(Connection::Connecting { attempt: current, .. }) if *current == attempt
        )
    }

    /// Tells the waiting agents how their connection attempts ended.
    fn answer_waiting_agents(&mut self) {
        if self.mcp_live.waiting.is_empty() {
            return;
        }
        for waiting in std::mem::take(&mut self.mcp_live.waiting) {
            if self.connecting(&waiting.id, waiting.attempt) {
                self.mcp_live.waiting.push(waiting);
                continue;
            }
            let session = match self.connections.get(&waiting.id) {
                Some(Connection::Connected { session, .. }) => Some(session.clone()),
                _ => None,
            };
            let _ = waiting.done.send(session);
        }
    }

    pub(super) fn refresh_for_agent(&mut self, id: &str) {
        if let Some(Connection::Connected { files, .. }) = self.connections.get_mut(id)
            && let Some(remote) = &mut files.remote
        {
            remote.refresh();
        }
    }

    pub fn rollback_agent_change(&mut self, id: u64) {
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
        let backend = self.mcp_backend();
        let task = worker.runtime.spawn({
            let broker = broker.clone();
            let activity = activity.clone();
            async move { broker.restore(&activity, backend).await }
        });
        // Not on the worker's runtime: this must answer when that one ends.
        self.spawn_mcp("mcp-restore", move || {
            let result = crate::worker::block_on(task)
                .unwrap_or_else(|_| Err("The MCP server closed.".into()));
            let refresh = result.is_ok();
            let server = activity.server_id.clone();
            broker.restored(activity, result);
            Event::Restored(server.filter(|_| refresh))
        });
    }

    /// Nothing of the live controls shows under a dialog or with MCP off.
    fn mcp_live_hidden(&self) -> bool {
        !self.mcp_live.broker.state().config.enabled || self.dialog.is_some() || self.mcp.is_open()
    }

    /// Follows the queue: the selected request, its denial reason and the
    /// guard of the one on screen. True when the view changed.
    pub(super) fn poll_mcp_live(&mut self, tx: &mut Tx) -> bool {
        self.answer_waiting_agents();
        let queue = self.mcp_live.broker.state().pending();
        let selected = queue.get(self.mcp_live.current(&queue)).map(|item| item.id);
        let mut changed = std::mem::replace(&mut self.mcp_live.selected, selected) != selected;
        if self
            .mcp_live
            .denial
            .as_ref()
            .is_some_and(|denial| Some(denial.request) != selected)
        {
            self.close_mcp_denial(tx);
            changed = true;
        }
        let visible = selected.filter(|_| !self.mcp_live_hidden());
        let live = &mut self.mcp_live;
        // The guard starts when the request is on screen, not when it arrives.
        let shown = visible.filter(|id| live.drawn.get() == Some(*id));
        if live.shown != shown {
            live.shown = shown;
            live.armed = false;
            live.guard = shown.map(|_| Instant::now() + live.guard_time());
            #[cfg(feature = "dev")]
            if live.hold_guard {
                live.guard = None;
            }
            self.mcp.tip = None;
            changed = true;
        }
        let live = &mut self.mcp_live;
        if let Some(until) = live.guard {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                live.guard = None;
                live.armed = true;
                changed = true;
            } else {
                tx.wake_after(left);
            }
        }
        changed
    }

    /// Allows the request, unless the guard still holds or another request
    /// took its place.
    pub fn grant_approval(&mut self, id: u64, grant: Grant, tx: &mut Tx) {
        if !self.mcp_live.armed(id) {
            return;
        }
        self.mcp_live.broker.answer(id, grant.answer());
        self.close_mcp_denial(tx);
    }

    pub fn deny_approval(&mut self, id: u64, tx: &mut Tx) {
        let reason = match &self.mcp_live.denial {
            Some(denial) if denial.request == id => denial.edit.text.chars().take(500).collect(),
            _ => String::new(),
        };
        self.mcp_live.broker.answer(id, Answer::Deny(reason));
        self.close_mcp_denial(tx);
    }

    fn toggle_mcp_denial(&mut self, id: u64, tx: &mut Tx) {
        let open = self
            .mcp_live
            .denial
            .as_ref()
            .is_some_and(|denial| denial.request == id);
        self.close_mcp_denial(tx);
        if open {
            return;
        }
        self.mcp_live.denial = Some(Denial {
            request: id,
            edit: TextEdit::default(),
            previous_focus: tx.focused().map(str::to_owned),
        });
        tx.focus_when_shown(REASON, false);
    }

    /// Closes the reason's field, giving the focus back if the field had it.
    pub fn close_mcp_denial(&mut self, tx: &mut Tx) -> bool {
        let Some(denial) = self.mcp_live.denial.take() else {
            return false;
        };
        if tx.focused() == Some(REASON)
            && let Some(previous) = denial.previous_focus
        {
            tx.focus(previous, false);
        }
        true
    }

    fn show_approval(&mut self, id: u64, tx: &mut Tx) {
        self.close_mcp_denial(tx);
        self.mcp_live.selected = Some(id);
    }

    pub fn dismiss_mcp_activity(&mut self) -> bool {
        std::mem::take(&mut self.mcp_live.popover)
    }

    /// `VELA_DEV_MCP_LIVE`: sample requests and activity instead of agents.
    #[cfg(feature = "dev")]
    fn dev_mcp_live(&mut self, tx: &Tx) -> bool {
        let Some(mode) = vela_mcp_host::preview::requested() else {
            return false;
        };
        if crate::dev::uses_default_config() {
            return false;
        }
        if self.mcp_live.preview.is_some() {
            return true;
        }
        let Some(server) = self.servers.first() else {
            return false;
        };
        let live = &mut self.mcp_live;
        let preview =
            vela_mcp_host::preview::fill(&live.broker, &mode, &server.id, server.display_name());
        live.hold_guard = preview.hold_guard;
        live.popover |= preview.popover;
        if let Some((request, reason)) = preview.denial {
            live.selected = Some(request);
            live.denial = Some(Denial {
                request,
                edit: TextEdit::new(reason),
                previous_focus: tx.focused().map(str::to_owned),
            });
        }
        live.preview = Some(preview.pending);
        true
    }
}

// ----- View -----

/// What the header's Agents button counts, while MCP is on and there is
/// something to show: the pending requests and the temporary approvals.
fn agents(ws: &Workspace) -> Option<(usize, usize)> {
    let state = ws.mcp_live.broker.state();
    if !state.config.enabled {
        return None;
    }
    let count = state.pending().len();
    let temporary = state.jit.active_count(SystemTime::now());
    (count > 0 || temporary > 0 || !state.agents.is_empty() || !state.history.is_empty())
        .then_some((count, temporary))
}

/// The Agents button's width with its label and without it.
pub fn agents_widths(ws: &Workspace) -> Option<[f32; 2]> {
    let (count, temporary) = agents(ws)?;
    let pending = if count > 0 {
        12. + 6. + label_width(&count.to_string(), 12.)
    } else {
        0.
    };
    let temporary = if temporary > 0 {
        // Padding, clock icon and its gap, plus the button gap.
        12. + 12. + 3. + 6. + label_width(&temporary.to_string(), 12.)
    } else {
        0.
    };
    Some([
        HEADER_BUTTON_CHROME + label_width("Agents", 13.) + pending + temporary,
        button::HEADER_HEIGHT + if count > 0 { pending } else { temporary },
    ])
}

/// The header's Agents button. Without its label it counts only the most
/// pressing: the requests, or else the temporary approvals.
pub fn agents_button(ws: &Workspace, labelled: bool, t: &Theme) -> Option<El> {
    let (count, temporary) = agents(ws)?;
    let temporary = if labelled || count == 0 { temporary } else { 0 };
    let variant = if ws.mcp_live.popover {
        Variant::Selected
    } else {
        Variant::Secondary
    };
    let button = button::header(
        AGENTS,
        variant,
        button::header_label(IconName::Activity, "Agents", variant, t)
            .into_iter()
            .take(if labelled { 2 } else { 1 })
            .chain((count > 0).then(|| {
                pill(count.to_string(), t.warning, t.warning_bg)
                    .key("mcp-pending-count")
                    .transition(if t.still {
                        Transition::none()
                    } else {
                        motion::only_in(Transition::opacity())
                    })
            }))
            .chain((temporary > 0).then(|| temporary_pill(temporary, t))),
        t,
    )
    .label("Agents")
    .on_press(|s: &mut App| {
        s.ws.mcp_live.popover = !s.ws.mcp_live.popover;
    });
    Some(if labelled {
        button
    } else {
        button.help("Agents")
    })
}

/// The Edits warning, the approval request and the activity popover, over the
/// window and over Settings.
pub fn view(ws: &Workspace, t: &Theme, cx: &mut Cx<App>) -> Option<El> {
    let live = &ws.mcp_live;
    let queue = live.broker.state().pending();
    let hidden = ws.mcp_live_hidden();
    let index = live.current(&queue);
    let drawn = queue.get(index).map(|item| item.id).filter(|_| !hidden);
    let before = live.drawn.replace(drawn);
    if before != drawn {
        live.replaced.set(before.is_some());
        // The guard counts from this frame.
        ws.inbox.push(workspace::Event::Tick);
    }
    // When the control with the focus goes away, Rune hands the focus to the
    // next one. That must never be a grant button, nor whatever lies behind a
    // request that was just answered: the focus ends with it.
    if before.is_some() || drawn.is_some() {
        cx.no_focus_rescue();
    }
    if hidden {
        return None;
    }
    let window = ws.environment.get();
    let approval = queue
        .get(index)
        .map(|_| approval(ws, &queue, index, live.replaced.get(), window.width, t));
    let state = live.broker.state();
    let conflict = state
        .conflict
        .as_ref()
        .filter(|(until, _)| *until > Instant::now())
        .map(|(_, message)| {
            let banner = row()
                .key(CONFLICT)
                .role("alert")
                .modal_exempt(true)
                .hit()
                .w((window.width - 32.).min(456.))
                .items_start()
                .gap(8.)
                .px(12.)
                .py(8.)
                .radius(8.)
                .border(1., Theme::fade(t.warning, 0.35))
                .fill(t.warning_bg)
                .shadow(4., 16., t.overlay)
                .child(icon(IconName::Warning).color(t.warning).mt(2.))
                .child(
                    text(short(message, 220))
                        .font(type_::BODY)
                        .color(t.warning)
                        .min_w(0.)
                        .grow(1.)
                        .shrink()
                        .wrap_anywhere(),
                );
            let banner = if approval.is_none() {
                banner.pin(None, None, Some(12.), Some(12.))
            } else {
                banner.pin(None, Some(94.), Some(12.), None)
            };
            motion::plain(banner, t.still)
        });
    let activity = live
        .popover
        .then(|| activity(ws, &state, window.width, t))
        .into_iter()
        .flatten();
    let layers: Vec<El> = conflict
        .into_iter()
        .chain(approval)
        .chain(activity)
        .collect();
    (!layers.is_empty()).then(|| {
        let overlay = el()
            .key(OVERLAY)
            .absolute(0., 0.)
            .w_full()
            .h_full()
            .modal_exempt(true)
            .children(layers);
        // It leaves with its last layer, and would fade that one again.
        motion::plain(overlay, t.still)
    })
}

/// The request on screen. What shows its data hangs from keys with its id, so
/// that Rune never takes it for a part of another request: what the request
/// before it drew goes in the same frame. One that `replaced` another is whole
/// from its first frame.
fn approval(
    ws: &Workspace,
    queue: &[Arc<Approval>],
    index: usize,
    replaced: bool,
    window: f32,
    t: &Theme,
) -> El {
    let live = &ws.mcp_live;
    let item = &queue[index];
    let id = item.id;
    let preview = &item.preview;
    let text_of = approval_text(preview, &item.server);
    let full_text = text_of.tooltip_lines.join("\n");
    let operation = operation_line(&preview.operation, preview.scope_parameter.as_deref());
    let tone = if operation.danger { t.danger } else { t.text };
    let connects = preview.operation.starts_with("Connect via SSH");
    let can_grant = (!preview.paths.is_empty() || preview.command.is_some()) && !connects;
    let note = if connects {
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
    let of_request = |el: El, part: &str| {
        let el = el.key(format!("{APPROVAL}/{part}/{id}"));
        motion::plain(el, replaced || t.still)
    };
    let width = window.min(600.) - 24.;
    let mut panel = motion::plain(panel(APPROVAL, width, t), t.still)
        .role("group")
        .label("Approval request")
        .pin(None, None, Some(12.), Some(12.))
        .padding(12.)
        .gap(8.)
        .child_exit(Transition::none())
        .child(approval_header(item, queue, index, of_request, t));
    let mut request = col().w_full().min_w(0.).gap(8.).child(
        row()
            .key(OPERATION)
            .items_center()
            .gap(8.)
            .min_w(0.)
            .child(icon(operation_icon(operation.kind)).color(tone))
            .child(
                text(operation.text)
                    .font(type_::BODY_MEDIUM)
                    .color(tone)
                    .min_w(0.)
                    .grow(1.)
                    .shrink()
                    .truncate(),
            ),
    );
    if !text_of.targets.is_empty() {
        let targets = col().children(text_of.targets.iter().map(|line| {
            row()
                .items_baseline()
                .gap(8.)
                .min_w(0.)
                .children(
                    line.label
                        .map(|label| text(label).font(type_::META).color(t.secondary_text).w(32.)),
                )
                .child(
                    text(middle(&line.value, 64))
                        .font(type_::MONO_META)
                        .color(t.text)
                        .min_w(0.)
                        .grow(1.)
                        .shrink()
                        .truncate(),
                )
        }));
        request = request.child(if full_text.is_empty() {
            targets.key(TARGET)
        } else {
            with_tip(targets, TARGET, full_text.clone(), Side::Top)
        });
    }
    if !preview.warnings.is_empty() {
        request = request.child(
            row()
                .flex_wrap()
                .gap(4.)
                .children(preview.warnings.iter().map(|warning| {
                    let (color, fill) = if warning.contains("ContainsSudo") {
                        (t.danger, t.danger_bg)
                    } else {
                        (t.warning, t.warning_bg)
                    };
                    pill(warning_label(warning), color, fill)
                })),
        );
    }
    if let Some(reason) = &preview.agent_reason {
        request = request.child(
            text(format!("“{}”", short(reason, 200)))
                .font(type_::BODY)
                .color(t.secondary_text)
                .wrap_anywhere(),
        );
    }
    let diff = preview.unified_diff.as_deref();
    if diff.is_some_and(|diff| diff.lines().nth(160).is_some()) {
        request = request.child(muted("Showing the first 160 lines.", t).color(t.warning));
    }
    if let Some(diff) = diff {
        request = request.child(code_box(diff, true, t).key(format!("{CODE}/{id}")));
    } else if let Some(command) = text_of.command.as_deref() {
        request = request.child(with_tip(
            code_box(command, false, t),
            format!("{CODE}/{id}"),
            full_text,
            Side::Top,
        ));
    }
    let left = item.deadline.saturating_duration_since(Instant::now());
    request = request.child(
        row()
            .items_center()
            .justify_between()
            .gap(8.)
            .child(muted(note, t).shrink())
            .child(
                text(format!("Expires in {}", countdown(left)))
                    .font(type_::MONO_META)
                    .color(t.secondary_text),
            ),
    );
    let armed = live.armed(id);
    let buttons: &[&str] = if can_grant {
        &["Always Allow", "Allow This for 15 Min", "Allow Once"]
    } else {
        &["Allow Once"]
    };
    // The width of the buttons in one row: the group keeps it, so it wraps
    // whole instead of breaking beside Deny.
    let one_row = buttons
        .iter()
        .map(|label| 2. * 8. + 16. + 6. + label_width(label, 12.) + 6.)
        .sum::<f32>()
        - 6.;
    let mut grants = row()
        .key(GRANTS)
        .grow(1.)
        .min_w(one_row.min(width - 26.))
        .flex_wrap()
        .justify_end()
        .items_center()
        .gap(6.);
    if can_grant {
        grants = grants
            .child(grant_button(
                Grant::Save,
                id,
                armed,
                IconName::Pin,
                "Always Allow",
                "Saves a rule for this exact operation in the server’s MCP settings.",
                t,
            ))
            .child(grant_button(
                Grant::Session,
                id,
                armed,
                IconName::Clock,
                "Allow This for 15 Min",
                "Allows this exact operation for 15 minutes.",
                t,
            ));
    }
    grants = grants.child(grant_button(
        Grant::Once,
        id,
        armed,
        IconName::Check,
        "Allow Once",
        "Allows this call only.",
        t,
    ));
    // Deny on the leading edge; the grants, which differ in lifetime, are
    // grouped on the trailing edge. When they don't fit one row, the group
    // wraps whole to a second row.
    let actions = row()
        .flex_wrap()
        .items_center()
        .gaps(8., 12.)
        .child(
            approval_button(deny_key(id), IconName::Close, "Deny", t.danger, t)
                .on_press(move |s: &mut App, tx: &mut Tx| s.ws.deny_approval(id, tx)),
        )
        .child(grants);
    // Nor do the panel and the controls that every request shares slide from
    // the shape of the request before.
    if replaced && !armed {
        panel = panel.motion(Spring::NONE);
    }
    panel
        .child(of_request(request, "request"))
        .child(reason(ws, id, t))
        .child(of_request(actions, "actions"))
}

fn approval_header(
    item: &Approval,
    queue: &[Arc<Approval>],
    index: usize,
    of_request: impl Fn(El, &str) -> El,
    t: &Theme,
) -> El {
    let count = queue.len();
    let header = row()
        .key("mcp-approval-header")
        .child_exit(Transition::none())
        .items_center()
        .gap(8.)
        .min_w(0.)
        .child(icon(IconName::Activity).color(t.warning))
        .child(of_request(
            text(short(&item.agent, 80))
                .font(type_::BODY_MEDIUM)
                .color(t.text)
                .max_w(160.)
                .truncate(),
            "agent",
        ))
        .child(of_request(
            text(format!("on {}", short(&item.server, 60)))
                .font(type_::BODY)
                .color(t.secondary_text)
                .min_w(0.)
                .grow(1.)
                .shrink()
                .truncate(),
            "server",
        ));
    if count < 2 {
        return header;
    }
    let step = |key: &str, label: &str, name, position: usize| {
        let target = queue[position].id;
        button::shell(key, Variant::Secondary, t)
            .h(24.)
            .w(24.)
            .px(0.)
            .label(label)
            .help(format!("{label} Request"))
            .child(icon(name).color(t.text))
            .on_press(move |s: &mut App, tx: &mut Tx| s.ws.show_approval(target, tx))
    };
    let steps = row()
        .key("mcp-approval-steps")
        .items_center()
        .gap(4.)
        .child(step(
            PREVIOUS,
            "Previous",
            IconName::ArrowLeft,
            (index + count - 1) % count,
        ))
        .child(
            text(format!("{} / {count}", index + 1))
                .font(type_::MONO_META)
                .color(t.text),
        )
        .child(step(
            NEXT,
            "Next",
            IconName::ArrowRight,
            (index + 1) % count,
        ));
    header.child(motion::plain(steps, t.still))
}

/// The denial reason's field, or the button that opens it.
fn reason(ws: &Workspace, id: u64, t: &Theme) -> El {
    let toggle = |label: &str| {
        row()
            .key(ADD_REASON)
            .role("button")
            .label(label)
            .focusable(true)
            .h(24.)
            .px(6.)
            .items_center()
            .radius(6.)
            .border(1., Color::TRANSPARENT)
            .hover_group()
            .ghost_button(t)
            .child(
                text(label)
                    .font(type_::META)
                    .color(t.secondary_text)
                    .group_color(t.text)
                    .a11y_hidden(),
            )
            .on_press(move |s: &mut App, tx: &mut Tx| s.ws.toggle_mcp_denial(id, tx))
    };
    let denial = ws
        .mcp_live
        .denial
        .as_ref()
        .filter(|denial| denial.request == id);
    let Some(denial) = denial else {
        let add = toggle("Add Reason…").self_start().ml(-6.);
        return motion::plain(add, t.still);
    };
    let field = text_input::compact(text_input::field(
        REASON,
        "Optional reason for the agent",
        &denial.edit,
        "Optional reason for the agent",
        false,
        ws.settings_page.focused.as_deref() == Some(REASON),
        t,
    ))
    .grow(1.)
    .shrink()
    .min_w(0.)
    .edits(|s: &mut App| s.ws.mcp_live.reason())
    .on_input_key(move |s: &mut App, event, tx: &mut Tx| match event.key {
        Key::Enter => {
            s.ws.deny_approval(id, tx);
            true
        }
        Key::Escape => s.ws.close_mcp_denial(tx),
        _ => false,
    });
    let open = row()
        .key(format!("{APPROVAL}/reason/{id}"))
        .items_center()
        .gap(8.)
        .child(focused_field(field, REASON))
        .child(toggle("Remove Reason"));
    motion::plain(open, t.still)
}

fn approval_button(key: String, name: IconName, label: &str, color: Color, t: &Theme) -> El {
    button::shell(key, Variant::Secondary, t)
        .h(28.)
        .gap(6.)
        .label(label)
        .child(icon(name).color(color))
        .child(
            text(label)
                .font(type_::META_MEDIUM)
                .color(color)
                .a11y_hidden(),
        )
}

/// A neutral button with an icon and a label: no grant is the default action.
/// During the guard it is dimmed and inert, with no hover, focus or press.
fn grant_button(
    grant: Grant,
    id: u64,
    armed: bool,
    name: IconName,
    label: &str,
    help: &str,
    t: &Theme,
) -> El {
    let key = grant.key(id, armed);
    if armed {
        let button = approval_button(key, name, label, t.text, t)
            .help(help)
            .on_press(move |s: &mut App, tx: &mut Tx| s.ws.grant_approval(id, grant, tx));
        return motion::plain(button, t.still);
    }
    let guarded = row()
        .key(key)
        .role("button")
        .label(label)
        .description("Available in a moment")
        .help(help)
        .h(28.)
        .px(8.)
        .gap(6.)
        .items_center()
        .justify_center()
        .radius(6.)
        .border(1., Color::TRANSPARENT)
        .fill(button::neutral(t).0)
        .opacity(0.5)
        .child(icon(name).color(t.text))
        .child(
            text(label)
                .font(type_::META_MEDIUM)
                .color(t.text)
                .a11y_hidden(),
        );
    motion::plain(guarded, t.still)
}

/// Wrapped monospace lines, at most 144 px high. A diff shows its first 160
/// lines; a command is a single escaped line and always shows whole.
fn code_box(code: &str, diff: bool, t: &Theme) -> El {
    col()
        .w_full()
        .max_h(144.)
        .py(4.)
        .radius(6.)
        .fill(t.panel)
        .border(1., t.border)
        .border_layout()
        .scroll(rune::ScrollSpec::default())
        .children(
            code.lines()
                .take(if diff { 160 } else { usize::MAX })
                .map(|line| {
                    let kind = if diff {
                        classify_diff_line(line)
                    } else {
                        DiffLine::Context
                    };
                    let (color, fill) = match kind {
                        DiffLine::Header => (t.secondary_text, t.panel),
                        DiffLine::Added => (t.success, t.hover),
                        DiffLine::Removed => (t.danger, t.hover),
                        DiffLine::Context => (t.text, t.panel),
                    };
                    text(if diff {
                        short(line, 2048)
                    } else {
                        line.to_owned()
                    })
                    .font(type_::MONO_META)
                    .color(color)
                    .fill(fill)
                    .w_full()
                    .min_h(18.)
                    .px(8.)
                    .wrap_anywhere()
                }),
        )
}

/// Keys of the agents' controls in the dock's Activity, which can show with the
/// popover.
pub const DOCK: &str = "dock-";

fn agents_summary(state: &State) -> String {
    let mut agents: Vec<_> = state
        .agents
        .values()
        .map(|agent| short(agent, 60))
        .collect();
    agents.sort();
    if agents.is_empty() {
        "No agents connected".into()
    } else {
        format!("{} connected · {}", agents.len(), agents.join(", "))
    }
}

fn disconnect_agents(scope: &str, t: &Theme) -> El {
    small_danger(format!("{scope}{KILL}"), "Disconnect Agents", t).on_press(
        |s: &mut App, tx: &mut Tx| {
            s.ws.mcp_live.broker.kill();
            s.ws.close_mcp_denial(tx);
        },
    )
}

/// The filter buttons and the history rows that pass.
fn history(ws: &Workspace, state: &State, scope: &str, t: &Theme) -> (El, Vec<El>) {
    let filters = row()
        .key(format!("{scope}mcp-activity-filters"))
        .gap(4.)
        .px(12.)
        .py(8.)
        .children(
            [
                (Filter::All, "All"),
                (Filter::Approved, "Approved"),
                (Filter::Blocked, "Blocked"),
                (Filter::Rollback, "With Backups"),
            ]
            .map(|(filter, label)| {
                button::small_button(
                    format!("{scope}{}", filter_key(filter)),
                    label,
                    if filter == ws.mcp_live.filter {
                        Variant::Selected
                    } else {
                        Variant::Secondary
                    },
                    t,
                )
                .help(format!("{label} Request"))
                .on_press(move |s: &mut App| s.ws.mcp_live.filter = filter)
            }),
        );
    let mut rows: Vec<_> = state
        .history
        .iter()
        .filter(|row| ws.mcp_live.filter.matches(row))
        .map(|row| activity_row(row, scope, t))
        .collect();
    if rows.is_empty() {
        rows.push(
            text("No matching activity")
                .key(format!("{scope}mcp-activity-none"))
                .font(type_::BODY)
                .color(t.secondary_text)
                .padding(12.),
        );
    }
    (filters, rows)
}

/// The agents in the dock's Activity: who is connected, the temporary
/// approvals and what they did. `None` without anything to show.
pub fn agents_section(ws: &Workspace, t: &Theme) -> Option<Vec<El>> {
    let state = ws.mcp_live.broker.state();
    let temporary = temporary_rows(ws, &state, DOCK, t);
    if !state.config.enabled
        || (temporary.is_empty() && state.agents.is_empty() && state.history.is_empty())
    {
        return None;
    }
    let mut heading = crate::activity::heading("Agents", t).child(
        text(agents_summary(&state))
            .key("summary")
            .font(type_::META)
            .color(t.secondary_text)
            .shrink()
            .min_w(0.)
            .truncate(),
    );
    if !state.agents.is_empty() || !temporary.is_empty() {
        heading = heading.child(disconnect_agents(DOCK, t));
    }
    let mut section = vec![heading];
    section.extend(temporary.into_iter().map(|row| {
        row.px(12.)
            .border_sides([0., 0., 1., 0.], t.border)
            .border_layout()
    }));
    if !state.history.is_empty() {
        let (filters, rows) = history(ws, &state, DOCK, t);
        section.push(filters.border_sides([0., 0., 1., 0.], t.border));
        section.extend(rows);
    }
    Some(section)
}

/// The popover's layers: one that takes the clicks outside it, and its panel.
fn activity(ws: &Workspace, state: &State, window: f32, t: &Theme) -> [El; 2] {
    let heading = row()
        .key("mcp-activity-heading")
        .items_center()
        .gap(8.)
        .px(12.)
        .py(8.)
        .child(
            col()
                .min_w(0.)
                .grow(1.)
                .shrink()
                .child(
                    text("Agent Activity")
                        .font(type_::BODY_MEDIUM)
                        .color(t.text),
                )
                .child(
                    text(agents_summary(state))
                        .font(type_::META)
                        .color(t.secondary_text)
                        .truncate(),
                ),
        )
        .child(disconnect_agents("", t));
    let (filters, rows) = history(ws, state, "", t);
    let list = col()
        .key("mcp-activity-list")
        .child_exit(Transition::none())
        .w_full()
        .max_h(340.)
        .border_sides([1., 0., 0., 0.], t.border)
        .border_layout()
        .scroll(rune::ScrollSpec::default())
        .children(rows);
    [
        el().key(ACTIVITY_DISMISS)
            .absolute(0., 0.)
            .w_full()
            .h_full()
            .modal_exempt(true)
            .hit()
            .on_press(|s: &mut App| {
                s.ws.dismiss_mcp_activity();
            })
            .focusable(false)
            .a11y_hidden(),
        motion::plain(panel(ACTIVITY, (window - 24.).min(620.), t), t.still)
            .role("dialog")
            .label("Agent Activity")
            .child_exit(Transition::none())
            .pin(None, Some(68.), Some(12.), None)
            .child(heading)
            .children(temporary_approvals(ws, state, t))
            .child(filters)
            .child(list),
    ]
}

fn temporary_rows(ws: &Workspace, state: &State, scope: &str, t: &Theme) -> Vec<El> {
    let now = SystemTime::now();
    let row_of = |grant: &vela_mcp::jit::ScopedGrant| {
        let id = grant.id;
        let parts = decode_scope(&grant.scope);
        let line = operation_line(&grant.action, parts.parameter.as_deref());
        let target = short(&scope_label(&grant.scope), 300);
        let server = ws
            .servers
            .iter()
            .find(|server| server.id == grant.server_id)
            .map_or(grant.server_id.as_str(), |server| server.display_name());
        let server = short(server, 60);
        let remaining = countdown(grant.expires_at.duration_since(now).unwrap_or_default());
        row()
            .key(format!("{scope}mcp-grant/{id}"))
            .items_center()
            .gap(8.)
            .py(4.)
            .min_h(40.)
            .help(format!("{server} · {}\n{target}", line.text))
            .child(icon(operation_icon(line.kind)).color(t.secondary_text))
            .child(
                col()
                    .grow(1.)
                    .shrink()
                    .min_w(0.)
                    .child(
                        text(format!("{} · {server}", line.text))
                            .font(type_::BODY)
                            .color(t.text)
                            .truncate(),
                    )
                    .child(
                        text(target)
                            .font(type_::MONO_META)
                            .color(t.secondary_text)
                            .truncate(),
                    ),
            )
            .child(
                text(remaining.clone())
                    .font(type_::MONO_META)
                    .color(t.secondary_text)
                    .label(format!("Expires in {remaining}")),
            )
            .child(
                small(format!("{scope}{}", revoke_key(id)), "Revoke", t)
                    .label(format!("Revoke {}", line.text))
                    .on_press(move |s: &mut App| s.ws.mcp_live.broker.revoke_grant(id)),
            )
    };
    state.jit.active(now).into_iter().map(row_of).collect()
}

fn temporary_approvals(ws: &Workspace, state: &State, t: &Theme) -> Option<El> {
    let rows = temporary_rows(ws, state, "", t);
    if rows.is_empty() {
        return None;
    }
    Some(
        col()
            .key(TEMPORARY)
            .px(12.)
            .py(8.)
            .border_sides([1., 0., 0., 0.], t.border)
            .border_layout()
            .child(
                text("Temporary Approvals")
                    .font(type_::BODY_MEDIUM)
                    .color(t.text),
            )
            .child(
                col()
                    .key("mcp-temporary-approvals-list")
                    .child_exit(Transition::none())
                    .w_full()
                    .max_h(160.)
                    .scroll(rune::ScrollSpec::default())
                    .children(rows),
            ),
    )
}

fn activity_row(activity: &Activity, scope: &str, t: &Theme) -> El {
    let id = activity.id;
    let (status, tone, fill) = match activity.status {
        Status::Auto => ("Auto", t.success, t.hover),
        Status::Approved => ("Approved", t.success, t.hover),
        Status::Blocked => ("Blocked", t.warning, t.warning_bg),
        Status::Denied => ("Denied", t.danger, t.hover),
        Status::Expired => ("Expired", t.secondary_text, t.hover),
        Status::Cancelled => ("Canceled", t.secondary_text, t.hover),
        Status::Error => ("Error", t.danger, t.hover),
        Status::Reverted => ("Restored", t.success, t.hover),
    };
    let operation = if activity.target.is_empty() {
        activity.operation.clone()
    } else {
        format!("{} {}", activity.operation, short(&activity.target, 300))
    };
    let detail = [activity.server.as_str(), activity.detail.as_str()]
        .into_iter()
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    let restored = activity.status == Status::Reverted;
    let mut description = col().grow(1.).shrink().min_w(0.).child(
        text(operation.clone())
            .font(type_::MONO_META)
            .color(t.text)
            .truncate(),
    );
    if !detail.is_empty() {
        description = description.child(
            text(short(&detail, 240))
                .font(type_::META)
                .color(t.secondary_text)
                .truncate(),
        );
    }
    let restore = activity.backup_id.is_some().then(|| {
        if restored || activity.restoring {
            row().key("restored").w(88.).justify_center().child(
                text(if restored { "Restored" } else { "Restoring…" })
                    .font(type_::META)
                    .color(t.secondary_text),
            )
        } else {
            small_icon_text_button(
                format!("{scope}{}", restore_key(id)),
                IconName::RotateCcw,
                "Restore",
                Variant::Secondary,
                t,
            )
            .w(88.)
            .on_press(move |s: &mut App| s.ws.rollback_agent_change(id))
        }
    });
    row()
        .key(format!("{scope}{}", activity_key(id)))
        .child_exit(Transition::none())
        .items_center()
        .gap(8.)
        .px(12.)
        .py(4.)
        .min_h(42.)
        .border_sides([0., 0., 1., 0.], t.border)
        .border_layout()
        .help(format!("{operation} · {detail}"))
        .child(
            text(local_time(activity.time))
                .font(type_::MONO_META)
                .color(t.secondary_text),
        )
        .child(
            text(short(&activity.agent, 80))
                .font(type_::BODY)
                .color(t.text)
                .w(76.)
                .truncate(),
        )
        .child(description)
        .child(pill(status.to_owned(), tone, fill))
        .children(restore)
}

/// A raised panel that keeps the pointer from what is under it and stays
/// usable over Settings.
fn panel(key: &str, width: f32, t: &Theme) -> El {
    col()
        .key(key)
        .modal_exempt(true)
        .hit()
        .w(width)
        .min_w(0.)
        .radius(12.)
        .border(1., t.border)
        .border_layout()
        .fill(t.raised)
        .shadow(4., 16., t.overlay)
}

fn pill(label: String, color: Color, fill: Color) -> El {
    text(label)
        .font(PILL)
        .color(color)
        .px(6.)
        .radius(999.)
        .fill(fill)
}

const PILL: TextStyle = TextStyle::new(12., 500.).lh(type_::LINE);

fn temporary_pill(count: usize, t: &Theme) -> El {
    let label = format!(
        "{count} temporary approval{} active",
        if count == 1 { "" } else { "s" }
    );
    row()
        .key(TEMPORARY_COUNT)
        .label(label.clone())
        .help(label)
        .items_center()
        .gap(3.)
        .px(6.)
        .radius(999.)
        .fill(t.warning_bg)
        .child(sized(IconName::Clock, 12.).color(t.warning))
        .child(
            text(count.to_string())
                .font(PILL)
                .color(t.warning)
                .a11y_hidden(),
        )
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
