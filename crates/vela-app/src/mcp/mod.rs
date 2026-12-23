//! The MCP screens: the configuration in mcp.toml, the dialogs over the window
//! (Connect Agents, a server's access sheet, the profile editor, the rollback
//! limits and their confirmations) and the server header's MCP button. Settings
//! → MCP is in [`settings`], the sheets in [`permissions`], the agent installer
//! in [`harnesses`] and what agents do while Vela runs in [`live`].

pub mod harnesses;
pub mod live;
pub mod permissions;
pub mod settings;

use std::{
    io,
    time::{Duration, Instant, SystemTime},
};

use rune::{Align, Color, El, Key, Side, TextEdit, TextStyle, Transition, Tx, col, el, row, text};
use vela_mcp::{
    McpConfig, PolicyDecision, ROLLBACK_DIR_NAME, RollbackStore, config::ConfigSnapshot,
    harness::HarnessId, rollback::RollbackUsage,
};
use vela_mcp_host::{
    broker::{Reply, UiRequest},
    model::{Change, HarnessResults, HarnessScan, McpHeaderStatus, PendingChanges, Tone},
};

use crate::{
    App,
    components::{
        button::{self, Variant, button, small_button},
        dropdown, modal, motion,
        text_input::{self, Edits as _},
        tooltip,
    },
    dev,
    icons::{IconName, icon, sized},
    theme::{Theme, type_},
    workspace::{self, Workspace},
};
use permissions::{ProfileDraft, ServerDraft};

/// The dialog's panel; it takes the focus until a control gets it.
pub const DIALOG: &str = "mcp-dialog";
pub const SCROLL: &str = "mcp-dialog/scroll";
pub const CANCEL: &str = "mcp-cancel";
pub const CONFIRM: &str = "mcp-confirm";
pub const HEADER: &str = "open-server-mcp";
pub const MENU: &str = "mcp-menu";
const TIP: &str = "mcp-tip";
/// How long "Copied" stays on a copy button.
const COPIED: Duration = Duration::from_secs(2);
/// Time to move from an element to its hover card before the card closes.
const TIP_GRACE: Duration = Duration::from_millis(150);

pub fn menu_item_key(index: usize) -> String {
    format!("{MENU}/{index}")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Profile(String),
    Server(String),
}

pub enum View {
    Harnesses,
    Server(Box<ServerDraft>),
    ChoosePreset,
    Profile(Box<ProfileDraft>),
    Limits(Box<[TextEdit; 3]>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Confirmation {
    Replace(HarnessId),
    Discard,
    DeleteProfile(String),
    Clear,
}

/// The controls that open a menu of choices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Select {
    /// Settings → MCP → Test a Rule: the profile or server to test.
    Simulator,
    ServerProfile,
    Exec,
    Sudo,
}

impl Select {
    pub fn key(self) -> &'static str {
        match self {
            Self::Simulator => "mcp-sim-target",
            Self::ServerProfile => "mcp-server-profile",
            Self::Exec => "mcp-exec",
            Self::Sudo => "mcp-sudo",
        }
    }
}

/// A hover card with text that a tooltip can't hold: it wraps, scrolls and
/// stays while the pointer is on it.
pub struct Tip {
    anchor: String,
    text: String,
    side: Side,
    over_anchor: bool,
    over_card: bool,
    left: Option<Instant>,
}

/// What a dialog shows: title, body, footer hint, action and whether the
/// action is available.
pub type Content = (String, El, String, Option<&'static str>, bool);

/// Background results for the MCP screens.
pub enum Event {
    Loaded(io::Result<ConfigSnapshot>),
    Saved {
        result: io::Result<ConfigSnapshot>,
        close_after: bool,
        reply: Option<Reply<io::Result<()>>>,
    },
    Usage(io::Result<RollbackUsage>),
    BackupAction(io::Result<()>),
    Scanned(io::Result<HarnessScan>),
    Diff(HarnessId, Change, String),
    Applied(HarnessResults, HarnessScan),
    /// The broker's worker asks the workspace for something.
    Request(UiRequest),
    /// The broker's state changed, or a second passed while it counts down.
    Live,
    /// The agent that asked for this connection attempt gave up.
    ConnectAbandoned {
        id: String,
        attempt: u64,
    },
    /// A rollback ended; on success the server's remote pane reloads.
    Restored(Option<String>),
}

#[derive(Default)]
pub struct McpView {
    pub snapshot: Option<ConfigSnapshot>,
    loading: bool,
    saving: bool,
    pub config_error: Option<String>,
    conflict: bool,
    usage: Option<Result<RollbackUsage, String>>,
    pub scan: Option<HarnessScan>,
    scanning: bool,
    scan_error: Option<String>,
    pending: PendingChanges,
    diff: Option<(HarnessId, Option<String>)>,
    diff_scroll: [f32; 3],
    manual_preview: Option<HarnessId>,
    results: HarnessResults,
    applying: bool,
    copied: Option<(usize, Instant)>,
    pub dialog: Option<View>,
    pub confirmation: Option<Confirmation>,
    /// The dialog's scroll offset, overflow and viewport height.
    scroll: [f32; 3],
    /// What had the focus when the dialog opened.
    previous_focus: Option<String>,
    pub select: Option<Select>,
    simulator: TextEdit,
    simulator_expanded: bool,
    advanced_expanded: bool,
    simulate_target: Option<Target>,
    simulation: Option<Result<PolicyDecision, String>>,
    tip: Option<Tip>,
}

impl McpView {
    pub fn is_open(&self) -> bool {
        self.dialog.is_some() || self.confirmation.is_some()
    }

    pub fn config(&self) -> Option<&McpConfig> {
        self.snapshot.as_ref().map(|snapshot| &snapshot.config)
    }

    fn busy(&self) -> bool {
        self.loading || self.saving || self.applying
    }

    pub fn server_draft(&mut self) -> Option<&mut ServerDraft> {
        match &mut self.dialog {
            Some(View::Server(draft)) => Some(draft),
            _ => None,
        }
    }

    pub fn profile_draft(&mut self) -> Option<&mut ProfileDraft> {
        match &mut self.dialog {
            Some(View::Profile(draft)) => Some(draft),
            _ => None,
        }
    }
}

impl Workspace {
    fn spawn_mcp(&self, name: &str, job: impl FnOnce() -> Event + Send + 'static) {
        self.inbox
            .spawn(name, move || workspace::Event::Mcp(Box::new(job())));
    }

    pub fn mcp_event(&mut self, event: Event, tx: &mut Tx) {
        match event {
            Event::Loaded(result) => self.mcp_loaded(result, tx),
            Event::Saved {
                result,
                close_after,
                reply,
            } => self.mcp_saved(result, close_after, reply, tx),
            Event::Usage(result) => {
                self.mcp.usage = Some(result.map_err(|error| error.to_string()));
            }
            Event::BackupAction(Ok(())) => self.refresh_mcp_usage(),
            Event::BackupAction(Err(error)) => {
                self.mcp.usage = Some(Err(format!(
                    "Couldn’t complete the backup operation. {error}"
                )));
            }
            Event::Scanned(result) => self.harnesses_scanned(result),
            Event::Diff(id, action, diff) => self.harness_diff_ready(id, action, diff),
            Event::Applied(results, scan) => self.harnesses_applied(results, scan),
            Event::Request(request) => self.mcp_request(request, tx),
            Event::Live => {}
            Event::ConnectAbandoned { id, attempt } => self.abandon_agent_connect(&id, attempt, tx),
            Event::Restored(server) => {
                if let Some(id) = server {
                    self.refresh_for_agent(&id);
                }
            }
        }
    }

    /// Timers and what follows from the broker's state. True when the view
    /// changed.
    pub fn poll_mcp(&mut self, tx: &mut Tx) -> bool {
        let now = Instant::now();
        let mut changed = false;
        if let Some((_, since)) = self.mcp.copied {
            let left = COPIED.saturating_sub(now.duration_since(since));
            if left.is_zero() {
                self.mcp.copied = None;
                changed = true;
            } else {
                tx.wake_after(left);
            }
        }
        if let Some(left) = self.mcp.tip.as_ref().and_then(|tip| tip.left) {
            let remaining = TIP_GRACE.saturating_sub(now.duration_since(left));
            if remaining.is_zero() {
                self.mcp.tip = None;
                changed = true;
            } else {
                tx.wake_after(remaining);
            }
        }
        changed | self.poll_mcp_live(tx)
    }

    // ----- mcp.toml -----

    pub fn load_mcp(&mut self) {
        let Some(dir) = self.dir.clone() else { return };
        if self.mcp.loading || self.mcp.saving {
            return;
        }
        self.mcp.loading = true;
        self.mcp.config_error = None;
        self.spawn_mcp("mcp-load", move || {
            Event::Loaded(ConfigSnapshot::load(&dir))
        });
    }

    fn mcp_loaded(&mut self, result: io::Result<ConfigSnapshot>, tx: &mut Tx) {
        self.mcp.loading = false;
        self.mcp.conflict = false;
        match result {
            Ok(snapshot) => {
                let initial_load = self.mcp.snapshot.is_none();
                self.mcp.snapshot = Some(snapshot);
                self.sync_mcp_broker(tx);
                if let Some(View::Server(draft)) = &self.mcp.dialog {
                    let id = draft.id.clone();
                    self.make_server_draft(id);
                } else if initial_load
                    && let Some(request) = dev::mcp_view()
                    && let Some(id) = request.strip_prefix("profile:")
                {
                    self.open_mcp_profile(id, false, tx);
                }
            }
            Err(error) => {
                self.mcp.snapshot = None;
                self.sync_mcp_broker(tx);
                self.mcp.config_error = Some(format!("Couldn’t read mcp.toml. {error}"));
            }
        }
        self.refresh_mcp_usage();
    }

    pub fn save_mcp(
        &mut self,
        close_after: bool,
        tx: &mut Tx,
        change: impl FnOnce(&mut McpConfig),
    ) {
        self.save_mcp_with_reply(close_after, None, tx, change);
    }

    fn save_mcp_with_reply(
        &mut self,
        close_after: bool,
        reply: Option<Reply<io::Result<()>>>,
        tx: &mut Tx,
        change: impl FnOnce(&mut McpConfig),
    ) {
        let (Some(dir), Some(snapshot)) = (self.dir.clone(), self.mcp.snapshot.clone()) else {
            return;
        };
        if self.mcp.busy() || self.mcp.conflict {
            return;
        }
        let mut config = snapshot.config.clone();
        change(&mut config);
        if config == snapshot.config {
            if let Some(reply) = reply {
                let _ = reply.send(Ok(()));
            }
            if close_after {
                self.finish_mcp(tx);
            }
            return;
        }
        self.mcp.saving = true;
        self.mcp.config_error = None;
        self.spawn_mcp("mcp-save", move || Event::Saved {
            result: snapshot.save(&dir, &config),
            close_after,
            reply,
        });
    }

    fn mcp_saved(
        &mut self,
        result: io::Result<ConfigSnapshot>,
        close_after: bool,
        reply: Option<Reply<io::Result<()>>>,
        tx: &mut Tx,
    ) {
        self.mcp.saving = false;
        let answer = match result {
            Ok(snapshot) => {
                self.mcp.snapshot = Some(snapshot);
                self.sync_mcp_broker(tx);
                self.mcp.simulation = None;
                if close_after {
                    self.finish_mcp(tx);
                }
                self.refresh_mcp_usage();
                Ok(())
            }
            Err(error) => {
                self.mcp.conflict = error.kind() == io::ErrorKind::AlreadyExists;
                self.mcp.config_error = Some(if self.mcp.conflict {
                    "The configuration changed outside Vela.".into()
                } else {
                    format!("Couldn’t save mcp.toml. {error}")
                });
                Err(error)
            }
        };
        if let Some(reply) = reply {
            let _ = reply.send(answer);
        }
    }

    pub fn refresh_mcp_usage(&mut self) {
        let (Some(dir), Some(config)) = (&self.dir, self.mcp.config()) else {
            return;
        };
        let path = dir.join(ROLLBACK_DIR_NAME);
        let config = config.rollback.clone();
        self.spawn_mcp("mcp-usage", move || {
            Event::Usage((|| {
                if !path.try_exists()? {
                    return Ok(RollbackUsage {
                        count: 0,
                        total_bytes: 0,
                        max_total_bytes: config.max_total_bytes,
                    });
                }
                RollbackStore::new(path, config)?.usage(SystemTime::now())
            })())
        });
    }

    fn reload_mcp_draft(&mut self, tx: &mut Tx) {
        if let Some(View::Profile(_) | View::Limits(_)) = self.mcp.dialog {
            self.finish_mcp(tx);
        }
        self.load_mcp();
    }

    // ----- Dialogs -----

    fn start_mcp(&mut self, tx: &mut Tx) {
        if self.mcp.previous_focus.is_none() {
            self.mcp.previous_focus = tx.focused().map(str::to_owned);
        }
        self.mcp.select = None;
        self.mcp.tip = None;
        self.reset_mcp_focus(tx);
        self.mcp.scroll = [0.; 3];
        tx.scroll_to_instant(SCROLL, 0., 0.);
    }

    /// The panel itself takes the focus, so no button looks chosen.
    fn reset_mcp_focus(&self, tx: &mut Tx) {
        tx.focus_when_shown(DIALOG, false);
    }

    pub fn finish_mcp(&mut self, tx: &mut Tx) {
        self.mcp.dialog = None;
        self.mcp.confirmation = None;
        self.mcp.pending = PendingChanges::default();
        self.mcp.diff = None;
        self.mcp.manual_preview = None;
        self.mcp.select = None;
        if let Some(focus) = self.mcp.previous_focus.take() {
            tx.focus(focus, tx.focus_visible());
        }
        self.show_next_prompt(tx);
    }

    pub fn cancel_mcp(&mut self, tx: &mut Tx) {
        if self.mcp.select.is_some() {
            self.dismiss_mcp_select(tx);
        } else if self.mcp.saving || self.mcp.applying {
        } else if self.mcp.confirmation.take().is_some() {
            if self.mcp.dialog.is_none() {
                self.finish_mcp(tx);
            } else {
                self.reset_mcp_focus(tx);
            }
        } else if self.mcp_has_draft_changes() {
            self.mcp.confirmation = Some(Confirmation::Discard);
            self.reset_mcp_focus(tx);
        } else {
            self.finish_mcp(tx);
        }
    }

    pub fn confirm_mcp(&mut self, tx: &mut Tx) {
        if self.mcp.saving || self.mcp.applying || self.mcp.select.is_some() {
            return;
        }
        match self.mcp.confirmation.take() {
            Some(Confirmation::Replace(id)) => {
                self.toggle_harness_change(id, Change::Replace);
                self.reset_mcp_focus(tx);
            }
            Some(Confirmation::Discard) => self.finish_mcp(tx),
            Some(Confirmation::DeleteProfile(id)) => self.delete_mcp_profile(&id, tx),
            Some(Confirmation::Clear) => self.rollback_action(true, tx),
            None => match self.mcp.dialog {
                Some(View::Harnesses) => self.apply_mcp_harnesses(),
                Some(View::Server(_) | View::Profile(_)) => self.submit_permissions(tx),
                Some(View::Limits(_)) => self.save_rollback_limits(tx),
                _ => {}
            },
        }
    }

    /// `VELA_DEV_MCP_VIEW`; `profile:<id>` waits for the configuration.
    pub fn dev_open_mcp(&mut self, tx: &mut Tx) {
        let request = dev::mcp_view();
        if request.as_deref() == Some("harnesses") {
            if !self.settings_page.open {
                self.open_settings(tx);
            }
            self.select_settings_section(crate::settings::nav::Section::Mcp, tx);
            self.open_mcp_harnesses(tx);
        } else if let Some(id) = request
            .as_deref()
            .and_then(|request| request.strip_prefix("server:"))
            .and_then(|name| self.find(name))
        {
            self.select(&id);
            self.open_mcp_server(id, tx);
        }
    }

    pub fn mcp_header_status(&self, id: &str) -> McpHeaderStatus {
        McpHeaderStatus::for_server(self.mcp.config(), id)
    }

    fn scroll_mcp_page(&mut self, direction: f32, tx: &mut Tx) {
        let [offset, overflow, height] = self.mcp.scroll;
        let next = (offset + height * direction * 0.8).clamp(0., overflow.max(0.));
        tx.scroll_to_instant(SCROLL, 0., next);
    }

    // ----- Menus of choices -----

    fn mcp_choices(&self, select: Select) -> (Vec<(String, String)>, String) {
        match select {
            Select::Simulator => self.simulator_choices(),
            Select::ServerProfile => self.profile_choices(),
            Select::Exec => self.exec_choices(),
            Select::Sudo => self.sudo_choices(),
        }
    }

    pub fn toggle_mcp_select(&mut self, select: Select, tx: &mut Tx) {
        if self.mcp.select == Some(select) {
            self.dismiss_mcp_select(tx);
            return;
        }
        let (choices, selected) = self.mcp_choices(select);
        let index = choices
            .iter()
            .position(|(value, _)| *value == selected)
            .unwrap_or(0);
        self.mcp.select = Some(select);
        tx.focus_when_shown(menu_item_key(index), true);
    }

    pub fn dismiss_mcp_select(&mut self, tx: &mut Tx) {
        if let Some(select) = self.mcp.select.take() {
            tx.focus(select.key(), tx.focus_visible());
        }
    }

    fn choose_mcp(&mut self, select: Select, value: &str, tx: &mut Tx) {
        self.dismiss_mcp_select(tx);
        match select {
            Select::Simulator => self.choose_simulator_target(value),
            Select::ServerProfile => {
                if let Some(draft) = self.mcp.server_draft() {
                    draft.policy.profile_id = value.to_owned();
                }
            }
            Select::Exec => self.choose_exec(value),
            Select::Sudo => self.choose_sudo(value),
        }
    }

    // ----- Hover cards -----

    fn hover_tip(&mut self, anchor: &str, text: &str, side: Side, over: bool, tx: &mut Tx) {
        let current = self
            .mcp
            .tip
            .as_mut()
            .filter(|tip| tip.anchor == anchor && tip.text == text);
        match (current, over) {
            (Some(tip), over) => {
                tip.over_anchor = over;
                Self::tip_left(tip, tx);
            }
            (None, true) => {
                self.mcp.tip = Some(Tip {
                    anchor: anchor.to_owned(),
                    text: text.to_owned(),
                    side,
                    over_anchor: true,
                    over_card: false,
                    left: None,
                });
            }
            (None, false) => {}
        }
    }

    fn tip_left(tip: &mut Tip, tx: &mut Tx) {
        if tip.over_anchor || tip.over_card {
            tip.left = None;
        } else {
            tip.left = Some(Instant::now());
            tx.wake_after(TIP_GRACE);
        }
    }
}

// ----- View -----

/// Shows `value` in a hover card on `side` while the pointer rests on `el`.
fn with_tip(el: El, key: impl Into<String>, value: String, side: Side) -> El {
    let key = key.into();
    let anchor = key.clone();
    let label = value.clone();
    el.key(key)
        .on_hover_change(move |s: &mut App, over, tx: &mut Tx| {
            s.ws.hover_tip(&anchor, &value, side, over, tx);
        })
        .label(label)
}

/// The hover card: monospace lines at most 480 px wide and half the window
/// high, which scroll.
pub fn tip(ws: &Workspace, t: &Theme) -> Option<El> {
    let tip = ws.mcp.tip.as_ref()?;
    let window = ws.environment.get();
    let card = col()
        .key(TIP)
        .role("tooltip")
        .anchored(tip.anchor.clone(), tip.side, Align::Start, 2.)
        .modal_exempt(true)
        .enter_delay(0.5)
        .max_w((window.width - 16.).min(480.))
        .max_h(window.height * 0.5)
        .px(8.)
        .py(4.)
        .gap(4.)
        .radius(6.)
        .border(1., t.border)
        .fill(t.raised)
        .shadow(tooltip::SHADOW[0], tooltip::SHADOW[1], t.overlay)
        .hit()
        .scroll(rune::ScrollSpec::default())
        .on_hover_change(|s: &mut App, over, tx: &mut Tx| {
            if let Some(tip) = &mut s.ws.mcp.tip {
                tip.over_card = over;
                Workspace::tip_left(tip, tx);
            }
        })
        .children(tip.text.lines().map(|line| {
            text(line.to_owned())
                .font(type_::MONO_META)
                .color(t.text)
                .wrap_anywhere()
        }));
    // The text of an MCP request must not fade out over the next request.
    Some(if tip.anchor.starts_with(live::APPROVAL) {
        card.transition(motion::only_in(Transition::opacity()))
    } else {
        card
    })
}

/// How wide the label of the server header's MCP button may be.
const LABEL_MAX: f32 = 160.;

/// The MCP button's width with its label and without it.
pub fn header_widths(status: &McpHeaderStatus) -> [f32; 2] {
    let label = crate::details::label_width(&status.button_label(), 13.);
    [
        crate::details::HEADER_BUTTON_CHROME + label.min(LABEL_MAX),
        button::HEADER_HEIGHT,
    ]
}

/// The server header's MCP button. Its hover card says what the label does.
pub fn header_button(id: &str, status: &McpHeaderStatus, labelled: bool, t: &Theme) -> El {
    let color = if status.is_off() {
        t.secondary_text
    } else {
        t.text
    };
    // Without the label only the icon tells off from on.
    let shield = if status.is_off() && !labelled {
        IconName::ShieldOff
    } else {
        IconName::Shield
    };
    let id = id.to_owned();
    with_tip(
        button::header(
            HEADER,
            Variant::Secondary,
            std::iter::once(icon(shield).color(color)).chain(labelled.then(|| {
                text(status.button_label())
                    .font(type_::BODY_MEDIUM)
                    .color(color)
                    .max_w(LABEL_MAX)
                    .truncate()
                    .a11y_hidden()
            })),
            t,
        ),
        HEADER,
        status.tooltip(),
        Side::Bottom,
    )
    .label(format!("MCP access: {}", status.label()))
    .on_press(move |s: &mut App, tx: &mut Tx| s.ws.open_mcp_server(id.clone(), tx))
}

fn confirmation(confirmation: &Confirmation, enabled: bool, t: &Theme) -> Content {
    let (title, message, action) = match confirmation {
        Confirmation::Replace(id) => (
            "Replace the Vela entry?",
            format!(
                "Apply replaces the existing Vela entry for {} and saves a backup of the configuration file.",
                id.display_name()
            ),
            "Mark for Replacement",
        ),
        Confirmation::Discard => (
            "Discard changes?",
            "Your unsaved changes will be lost.".into(),
            "Discard",
        ),
        Confirmation::DeleteProfile(_) => (
            "Delete this profile?",
            "This removes the profile from mcp.toml.".into(),
            "Delete",
        ),
        Confirmation::Clear => (
            "Clear rollback backups?",
            "Saved backups will be permanently deleted.".into(),
            "Clear",
        ),
    };
    (
        title.into(),
        muted(message, t),
        String::new(),
        Some(action),
        enabled,
    )
}

fn content(ws: &Workspace, t: &Theme) -> Option<Content> {
    if let Some(question) = &ws.mcp.confirmation {
        return Some(confirmation(question, !ws.mcp.busy(), t));
    }
    Some(match ws.mcp.dialog.as_ref()? {
        View::Harnesses => {
            let hint = if ws.mcp.applying {
                "Applying changes…".into()
            } else {
                match ws.mcp.pending.len() {
                    0 => "No pending changes.".into(),
                    1 => "1 pending change".into(),
                    count => format!("{count} pending changes"),
                }
            };
            (
                "Connect Agents".into(),
                harnesses::body(ws, t),
                hint,
                Some("Apply"),
                ws.mcp.pending.can_apply(ws.mcp.scanning || ws.mcp.applying),
            )
        }
        View::Server(draft) => permissions::server_dialog(ws, draft, t),
        View::ChoosePreset => (
            "New Profile".into(),
            permissions::preset_choices(t),
            String::new(),
            None,
            false,
        ),
        View::Profile(draft) => permissions::profile_dialog(ws, draft, t),
        View::Limits(fields) => settings::limits_dialog(ws, fields, t),
    })
}

/// Names what [`content`] shows.
fn content_key(ws: &Workspace) -> &'static str {
    match (&ws.mcp.confirmation, &ws.mcp.dialog) {
        (Some(_), _) => "mcp-content/confirmation",
        (_, Some(View::Harnesses)) => "mcp-content/agents",
        (_, Some(View::Server(_))) => "mcp-content/server",
        (_, Some(View::ChoosePreset)) => "mcp-content/preset",
        (_, Some(View::Profile(_))) => "mcp-content/profile",
        (_, Some(View::Limits(_))) => "mcp-content/limits",
        (_, None) => "mcp-content",
    }
}

/// The open dialog or confirmation, over the window.
pub fn view(ws: &Workspace, t: &Theme) -> Option<El> {
    let (title, body, hint, action, enabled) = content(ws, t)?;
    // A dialog and its confirmation take turns in one panel. The key tells
    // them apart, so the one that goes takes everything with it at once.
    let body = body.key(content_key(ws));
    let cancel = button(
        CANCEL,
        if action.is_none() { "Close" } else { "Cancel" },
        Variant::Secondary,
        t,
    )
    .on_press(|s: &mut App, tx: &mut Tx| s.ws.cancel_mcp(tx));
    let action = action.map(|label| {
        if enabled {
            button(CONFIRM, label, Variant::Primary, t)
                .on_press(|s: &mut App, tx: &mut Tx| s.ws.confirm_mcp(tx))
        } else {
            disabled_button(label, t).h(30.)
        }
    });
    let footer = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.)
        .child(muted(hint, t).shrink())
        .child(
            row()
                .child_exit(Transition::none())
                .items_center()
                .gap(8.)
                .child(cancel)
                .children(action),
        );
    let width = if ws.mcp.confirmation.is_some()
        || matches!(ws.mcp.dialog, Some(View::Limits(_) | View::ChoosePreset))
    {
        modal::WIDTH
    } else {
        592.
    };
    let body = modal::scroll_body(SCROLL, body, ws.mcp.scroll, t, |s: &mut App, scroll| {
        s.ws.mcp.scroll = scroll;
    });
    let panel = modal::panel(
        DIALOG,
        &title,
        None,
        body,
        footer,
        width,
        t,
        true,
        |s: &mut App, tx: &mut Tx| s.ws.cancel_mcp(tx),
    )
    .focusable(true)
    .tab_index(-1)
    .autofocus()
    .no_focus_ring()
    .on_key_preview(|s: &mut App, event, tx: &mut Tx| {
        match event.key {
            Key::PageUp => s.ws.scroll_mcp_page(-1., tx),
            Key::PageDown => s.ws.scroll_mcp_page(1., tx),
            _ => return false,
        }
        true
    });
    Some(modal::backdrop(DIALOG, panel, t))
}

/// The open menu of choices, above the dialog or Settings.
pub fn menu(ws: &Workspace, t: &Theme) -> Option<El> {
    let select = ws.mcp.select?;
    let (choices, selected) = ws.mcp_choices(select);
    let count = choices.len();
    let panel = dropdown::panel(MENU, t)
        .role("menu")
        .max_w(348.)
        .scroll(rune::ScrollSpec::default())
        .anchored_fit(select.key(), Side::Bottom, Align::Start, dropdown::GAP)
        .modal_tx(true, |s: &mut App, tx: &mut Tx| s.ws.dismiss_mcp_select(tx))
        .children(
            choices
                .into_iter()
                .enumerate()
                .map(|(index, (value, label))| {
                    dropdown::item(menu_item_key(index), &label, value == selected, t)
                        .on_press(move |s: &mut App, tx: &mut Tx| {
                            s.ws.choose_mcp(select, &value, tx)
                        })
                        .on_key(move |s: &mut App, event, tx: &mut Tx| {
                            let next = match event.key {
                                Key::Down => (index + 1) % count,
                                Key::Up => (index + count - 1) % count,
                                Key::Tab => {
                                    s.ws.dismiss_mcp_select(tx);
                                    return true;
                                }
                                _ => return false,
                            };
                            tx.focus(menu_item_key(next), true);
                            true
                        })
                }),
        );
    Some(motion::pop(panel, -4., t.still))
}

/// The control that shows the choice and opens its menu, as wide as its row.
fn select_button(ws: &Workspace, select: Select, label: &str, t: &Theme) -> El {
    button::shell(select.key(), Variant::Secondary, t)
        .label(label)
        .expanded(ws.mcp.select == Some(select))
        .w_full()
        .min_w(0.)
        .gap(8.)
        .child(
            text(label)
                .font(type_::BODY_MEDIUM)
                .color(t.text)
                .pl(8.)
                .grow(1.)
                .shrink()
                .truncate()
                .a11y_hidden(),
        )
        .child(sized(IconName::ChevronDown, 14.).color(t.secondary_text))
        .on_press(move |s: &mut App, tx: &mut Tx| s.ws.toggle_mcp_select(select, tx))
}

/// The configuration error with its Reload button.
fn config_error(ws: &Workspace, t: &Theme) -> Option<El> {
    let message = ws.mcp.config_error.as_deref()?;
    Some(
        row()
            .key("mcp-config-error")
            .w_full()
            .items_center()
            .justify_between()
            .gap(8.)
            .child(muted(message, t).color(t.danger).shrink())
            .child(
                small("reload-mcp", "Reload", t)
                    .on_press(|s: &mut App, tx: &mut Tx| s.ws.reload_mcp_draft(tx)),
            ),
    )
}

/// A text field that edits what `edit` finds in the state.
#[allow(clippy::too_many_arguments)]
fn input(
    ws: &Workspace,
    key: impl Into<String>,
    label: &str,
    value: &TextEdit,
    placeholder: &str,
    mono: bool,
    t: &Theme,
    edit: impl Fn(&mut App) -> Option<&mut TextEdit> + Clone + 'static,
) -> El {
    let key = key.into();
    let focused = ws.settings_page.focused.as_ref() == Some(&key);
    let field = text_input::field(key.as_str(), label, value, placeholder, false, focused, t)
        .w_full()
        .edits(edit);
    let field = crate::settings::focused_field(field, key);
    if mono { field.font(MONO_BODY) } else { field }
}

const MONO_BODY: TextStyle = TextStyle::new(13., 400.).lh(type_::LINE).mono();

/// Wrapping 12 px secondary text.
fn muted(value: impl Into<String>, t: &Theme) -> El {
    text(value.into())
        .font(type_::META)
        .color(t.secondary_text)
        .min_w(0.)
        .wrap()
}

fn technical(value: impl Into<String>, t: &Theme) -> El {
    muted(value, t).font(type_::MONO_META)
}

/// A sentence with a word in the monospace font.
fn technical_sentence(before: &str, code: &str, after: &str, t: &Theme) -> El {
    let part = |value: &str| text(value).font(type_::META).color(t.secondary_text);
    row()
        .flex_wrap()
        .items_baseline()
        .gaps(0., 4.)
        .child(part(before))
        .child(
            row()
                .items_baseline()
                .child(part(code).font(type_::MONO_META))
                .child(part(after)),
        )
}

fn heading(value: impl Into<String>, t: &Theme) -> El {
    text(value.into()).font(type_::BODY_MEDIUM).color(t.text)
}

fn tone_color(tone: Tone, t: &Theme) -> Color {
    match tone {
        Tone::Neutral => t.secondary_text,
        Tone::Success => t.success,
        Tone::Warning => t.warning,
        Tone::Danger => t.danger,
    }
}

fn badge(value: impl Into<String>, tone: Tone, t: &Theme) -> El {
    text(value.into())
        .font(TextStyle::new(11., 500.).lh(type_::LINE))
        .color(if tone == Tone::Neutral {
            t.text
        } else {
            tone_color(tone, t)
        })
        .px(4.)
        .radius(5.)
        .fill(match tone {
            Tone::Neutral => t.selection,
            Tone::Success => t.hover,
            Tone::Warning => t.warning_bg,
            Tone::Danger => t.danger_bg,
        })
        .truncate()
}

/// One line of 12 px secondary text with the whole of it in a tooltip.
fn ellipsis(value: impl Into<String>, t: &Theme) -> El {
    let value = value.into();
    text(value.clone())
        .font(type_::META)
        .color(t.secondary_text)
        .min_w(0.)
        .shrink()
        .truncate()
        .help(value)
}

/// A 24 px button that can't be used now.
fn disabled_button(label: &str, t: &Theme) -> El {
    row()
        .key(format!("unavailable/{label}"))
        .role("button")
        .label(label)
        .description("Unavailable")
        .h(24.)
        .px(8.)
        .items_center()
        .radius(6.)
        .border(1., Color::TRANSPARENT)
        .fill(button::neutral(t).0)
        .opacity(0.65)
        .child(
            text(label)
                .font(type_::BODY)
                .color(t.secondary_text)
                .a11y_hidden(),
        )
}

fn small(key: impl Into<String>, label: &str, t: &Theme) -> El {
    small_button(key, label, Variant::Secondary, t)
}

/// [`small`] with its label in the danger colour.
fn small_danger(key: impl Into<String>, label: &str, t: &Theme) -> El {
    button::shell(key, Variant::Secondary, t)
        .h(24.)
        .px(9.)
        .label(label)
        .child(
            text(label)
                .font(type_::META_MEDIUM)
                .color(t.danger)
                .a11y_hidden(),
        )
}

/// A column whose parts come and go. Each needs a key, and goes at once.
fn stack() -> El {
    col().child_exit(Transition::none()).min_w(0.).gap(8.)
}

fn line(t: &Theme) -> El {
    el().w_full().h(1.).fill(t.border)
}

#[cfg(test)]
mod live_tests;
#[cfg(test)]
pub(crate) mod tests;
