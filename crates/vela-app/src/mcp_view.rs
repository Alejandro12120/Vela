#[path = "mcp_view/live.rs"]
mod live;
pub(super) use live::Live;

#[path = "mcp_view/harnesses.rs"]
mod harnesses;
#[path = "mcp_view/permissions.rs"]
mod permissions;
#[path = "mcp_view/settings.rs"]
mod settings;
pub(super) use settings::bind;

use std::{
    collections::HashMap,
    io,
    time::{Duration, SystemTime},
};

use gpui::{
    AnyElement, App, AppContext, ClickEvent, Context, Div, ElementId, Entity, FocusHandle,
    Focusable, FontWeight, IntoElement, Pixels, SharedString, Stateful, Window, div, prelude::*,
    px,
};
use vela_mcp::{
    McpConfig, PermissionProfile, ROLLBACK_DIR_NAME, RollbackStore, ServerAvailability,
    ServerMcpPolicy, config::ConfigSnapshot, harness::HarnessId, presets, rollback::RollbackUsage,
};

use super::{Theme, Variant, Workspace, button};
use crate::{
    components::{
        button::{icon_text_button, small_button, small_icon_button},
        dropdown, modal,
        text_input::TextInput,
    },
    context_menu::Tooltip,
    icons::{IconName, icon},
    mcp_model::{Change, HarnessScan, PendingChanges, Tone},
};

pub(super) struct McpView {
    snapshot: Option<ConfigSnapshot>,
    loading: bool,
    saving: bool,
    config_error: Option<String>,
    conflict: bool,
    usage: Option<Result<RollbackUsage, String>>,
    scan: Option<HarnessScan>,
    scanning: bool,
    scan_error: Option<String>,
    pending: PendingChanges,
    diff: Option<(HarnessId, Option<String>)>,
    diff_scroll: gpui::ScrollHandle,
    manual_preview: Option<HarnessId>,
    results: HashMap<HarnessId, (String, Tone)>,
    applying: bool,
    copied: Option<u64>,
    copy_generation: u64,
    dialog: Option<View>,
    confirmation: Option<Confirmation>,
    focus: FocusHandle,
    scroll: gpui::ScrollHandle,
    last: FocusHandle,
    previous_focus: Option<FocusHandle>,
    select: Option<&'static str>,
    choices: Vec<FocusHandle>,
    select_trigger: Option<FocusHandle>,
    simulator: Option<Entity<TextInput>>,
    simulator_expanded: bool,
    advanced_expanded: bool,
    simulate_target: Target,
    simulation: Option<Result<vela_mcp::PolicyDecision, String>>,
}

#[derive(Clone)]
enum Target {
    Profile(String),
    Server(String),
}

enum View {
    Harnesses,
    Server(Box<ServerDraft>),
    ChoosePreset,
    Profile(Box<ProfileDraft>),
    Limits([Entity<TextInput>; 3]),
}

enum Confirmation {
    Replace(HarnessId),
    Discard,
    DeleteProfile(String),
    Clear,
}

struct ServerDraft {
    id: String,
    initial: ServerMcpPolicy,
    policy: ServerMcpPolicy,
    advanced: bool,
    notes: Entity<TextInput>,
    rules: RuleInputs,
}

struct ProfileDraft {
    readonly: bool,
    advanced: bool,
    initial: Option<PermissionProfile>,
    profile: PermissionProfile,
    name: Entity<TextInput>,
    description: Entity<TextInput>,
    rules: RuleInputs,
}

struct RuleInputs {
    fields: HashMap<&'static str, Entity<TextInput>>,
    error: Option<(&'static str, &'static str)>,
}

impl McpView {
    pub(super) fn new(cx: &mut Context<Workspace>) -> Self {
        Self {
            snapshot: None,
            loading: false,
            saving: false,
            config_error: None,
            conflict: false,
            usage: None,
            scan: None,
            scanning: false,
            scan_error: None,
            pending: PendingChanges::default(),
            diff: None,
            diff_scroll: gpui::ScrollHandle::new(),
            manual_preview: None,
            results: HashMap::new(),
            applying: false,
            copied: None,
            copy_generation: 0,
            dialog: None,
            confirmation: None,
            focus: cx.focus_handle(),
            scroll: gpui::ScrollHandle::new(),
            last: cx.focus_handle().tab_stop(true),
            previous_focus: None,
            select: None,
            choices: Vec::new(),
            select_trigger: None,
            simulator: None,
            simulator_expanded: false,
            advanced_expanded: false,
            simulate_target: Target::Profile("readonly".into()),
            simulation: None,
        }
    }

    pub(super) fn is_open(&self) -> bool {
        self.dialog.is_some() || self.confirmation.is_some()
    }

    fn config(&self) -> Option<&McpConfig> {
        self.snapshot.as_ref().map(|snapshot| &snapshot.config)
    }

    fn busy(&self) -> bool {
        self.loading || self.saving || self.applying
    }
}

impl Workspace {
    pub(super) fn load_mcp(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dir) = self.dir.clone() else { return };
        if self.mcp.loading || self.mcp.saving {
            return;
        }
        self.mcp.loading = true;
        self.mcp.config_error = None;
        let task = cx
            .background_executor()
            .spawn(async move { ConfigSnapshot::load(&dir) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.mcp.loading = false;
                this.mcp.conflict = false;
                match result {
                    Ok(snapshot) => {
                        let initial_load = this.mcp.snapshot.is_none();
                        this.mcp.snapshot = Some(snapshot);
                        this.sync_mcp_broker(window, cx);
                        this.mcp.simulator.get_or_insert_with(|| {
                            input(cx, "Test a Rule", "", "Example: fs_read /srv/app.log", true)
                        });
                        if let Some(View::Server(draft)) = &this.mcp.dialog {
                            let id = draft.id.clone();
                            this.make_server_draft(id, cx);
                        } else if initial_load
                            && let Some(request) = crate::dev::mcp_view()
                            && let Some(id) = request.strip_prefix("profile:")
                        {
                            this.open_mcp_profile(id.into(), false, window, cx);
                        }
                    }
                    Err(error) => {
                        this.mcp.snapshot = None;
                        this.sync_mcp_broker(window, cx);
                        this.mcp.config_error = Some(format!("Couldn’t read mcp.toml. {error}"));
                    }
                }
                this.refresh_mcp_usage(window, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn save_mcp(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        close_after: bool,
        change: impl FnOnce(&mut McpConfig),
    ) {
        self.save_mcp_with_reply(window, cx, close_after, None, change);
    }

    fn save_mcp_with_reply(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        close_after: bool,
        reply: Option<crate::mcp_broker::Reply<io::Result<()>>>,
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
                self.finish_mcp(window, cx);
            }
            return;
        }
        self.mcp.saving = true;
        self.mcp.config_error = None;
        let task = cx
            .background_executor()
            .spawn(async move { snapshot.save(&dir, &config) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.mcp.saving = false;
                match result {
                    Ok(snapshot) => {
                        this.mcp.snapshot = Some(snapshot);
                        this.sync_mcp_broker(window, cx);
                        this.mcp.simulation = None;
                        if close_after {
                            this.finish_mcp(window, cx);
                        }
                        this.refresh_mcp_usage(window, cx);
                        if let Some(reply) = reply {
                            let _ = reply.send(Ok(()));
                        }
                    }
                    Err(error) => {
                        this.mcp.conflict = error.kind() == io::ErrorKind::AlreadyExists;
                        this.mcp.config_error = Some(if this.mcp.conflict {
                            "The configuration changed outside Vela.".into()
                        } else {
                            format!("Couldn’t save mcp.toml. {error}")
                        });
                        if let Some(reply) = reply {
                            let _ = reply.send(Err(error));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn refresh_mcp_usage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(dir), Some(config)) = (&self.dir, self.mcp.config()) else {
            return;
        };
        let path = dir.join(ROLLBACK_DIR_NAME);
        let config = config.rollback.clone();
        let task = cx.background_executor().spawn(async move {
            if !path.try_exists()? {
                return Ok(RollbackUsage {
                    count: 0,
                    total_bytes: 0,
                    max_total_bytes: config.max_total_bytes,
                });
            }
            RollbackStore::new(path, config)?.usage(SystemTime::now())
        });
        cx.spawn_in(window, async move |this, cx| {
            let result: io::Result<_> = task.await;
            let _ = this.update(cx, |this, cx| {
                this.mcp.usage = Some(result.map_err(|error| error.to_string()));
                cx.notify();
            });
        })
        .detach();
    }

    fn start_mcp(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mcp.previous_focus.is_none() {
            self.mcp.previous_focus = window.focused(cx).or_else(|| Some(self.focus.clone()));
        }
        self.clear_mcp_select();
        self.mcp.scroll = gpui::ScrollHandle::new();
        self.mcp.focus.focus(window, cx);
        cx.notify();
    }

    fn finish_mcp(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.mcp.dialog = None;
        self.mcp.confirmation = None;
        self.mcp.pending = PendingChanges::default();
        self.mcp.diff = None;
        self.mcp.manual_preview = None;
        self.clear_mcp_select();
        if let Some(focus) = self.mcp.previous_focus.take() {
            focus.focus(window, cx);
        }
        self.show_next_prompt(window, cx);
        cx.notify();
    }

    pub(super) fn cancel_mcp(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mcp.select.is_some() {
            self.dismiss_mcp_select(window, cx);
        } else if self.mcp.saving || self.mcp.applying {
            return;
        } else if self.mcp.confirmation.take().is_some() {
            if self.mcp.dialog.is_none() {
                self.finish_mcp(window, cx);
            } else {
                self.mcp.focus.focus(window, cx);
            }
        } else if self.mcp_has_draft_changes(cx) {
            self.mcp.confirmation = Some(Confirmation::Discard);
            self.mcp.focus.focus(window, cx);
        } else {
            self.finish_mcp(window, cx);
        }
        cx.notify();
    }

    pub(super) fn confirm_mcp(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mcp.saving || self.mcp.applying || self.mcp.select.is_some() {
            return;
        }
        match self.mcp.confirmation.take() {
            Some(Confirmation::Replace(id)) => {
                self.toggle_harness_change(id, Change::Replace, cx);
                self.mcp.focus.focus(window, cx);
            }
            Some(Confirmation::Discard) => self.finish_mcp(window, cx),
            Some(Confirmation::DeleteProfile(id)) => self.delete_mcp_profile(id, window, cx),
            Some(Confirmation::Clear) => self.rollback_action(true, window, cx),
            None => match self.mcp.dialog {
                Some(View::Harnesses) => self.apply_mcp_harnesses(window, cx),
                Some(View::Server(_) | View::Profile(_)) => self.submit_permissions(window, cx),
                Some(View::Limits(_)) => self.save_rollback_limits(window, cx),
                _ => {}
            },
        }
        cx.notify();
    }

    pub(super) fn dev_open_mcp(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let request = crate::dev::mcp_view();
        if request.as_deref() == Some("harnesses") {
            if !self.settings_open() {
                self.open_settings(window, cx);
            }
            self.select_settings_section(
                crate::workspace::settings_view::SettingsSection::Mcp,
                window,
                cx,
            );
            self.open_mcp_harnesses(window, cx);
        } else if let Some(name) = request
            .as_deref()
            .and_then(|request| request.strip_prefix("server:"))
            && let Some(server) = self
                .servers
                .iter()
                .find(|server| server.display_name() == name)
        {
            let id = server.id.clone();
            self.select(&id);
            self.open_mcp_server(id, window, cx);
        }
    }

    pub(super) fn mcp_header_status(&self, id: &str) -> McpHeaderStatus {
        McpHeaderStatus::for_server(self.mcp.config(), id)
    }

    pub(super) fn mcp_action_group(
        &self,
        id: &str,
        agents: Option<Stateful<Div>>,
        status: &McpHeaderStatus,
        label_max: Pixels,
        theme: Theme,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_1()
            .children(agents)
            .when(status.is_visible(), |group| {
                group.child(self.mcp_header(id, status, label_max, theme, cx))
            })
    }

    fn mcp_header(
        &self,
        id: &str,
        status: &McpHeaderStatus,
        label_max: Pixels,
        theme: Theme,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let tooltip: SharedString = status.tooltip().into();
        let id = id.to_owned();
        icon_text_button(
            "open-server-mcp",
            IconName::Shield,
            div()
                .max_w(label_max)
                .truncate()
                .child(status.button_label()),
            Variant::Secondary,
            status.is_off().then_some(theme.secondary_text),
            theme,
            cx.listener(move |this, _, window, cx| this.open_mcp_server(id.clone(), window, cx)),
        )
        .h(px(26.))
        .px_1()
        .debug_selector(|| "open-server-mcp".into())
        .aria_label(format!("MCP access: {}", status.label()))
        .focus(|style| style)
        .focus_visible(move |style| style.border_color(theme.accent))
        .hoverable_tooltip(move |_, cx| cx.new(|_| Tooltip::wrapped(tooltip.clone())).into())
    }

    pub(super) fn render_mcp_dialog(&self, theme: Theme, cx: &Context<Self>) -> Option<AnyElement> {
        let (title, body, hint, action, enabled) = if let Some(confirmation) =
            &self.mcp.confirmation
        {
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
                muted(message, theme).into_any_element(),
                String::new(),
                Some(action),
                !self.mcp.busy(),
            )
        } else {
            match self.mcp.dialog.as_ref()? {
                View::Harnesses => {
                    let count = self.mcp.pending.len();
                    let hint = if self.mcp.applying {
                        "Applying changes…".into()
                    } else if count == 0 {
                        "No pending changes.".into()
                    } else if count == 1 {
                        "1 pending change".into()
                    } else {
                        format!("{count} pending changes")
                    };
                    (
                        "Connect Agents".into(),
                        self.harnesses_body(theme, cx).into_any_element(),
                        hint,
                        Some("Apply"),
                        self.mcp
                            .pending
                            .can_apply(self.mcp.scanning || self.mcp.applying),
                    )
                }
                View::Server(draft) => self.server_dialog(draft, theme, cx),
                View::ChoosePreset => (
                    "New Profile".into(),
                    self.preset_choices(theme, cx).into_any_element(),
                    String::new(),
                    None,
                    false,
                ),
                View::Profile(draft) => self.profile_dialog(draft, theme, cx),
                View::Limits(fields) => self.limits_dialog(fields, theme, cx),
            }
        };
        let cancel = button(
            "mcp-cancel",
            if action.is_none() { "Close" } else { "Cancel" },
            Variant::Secondary,
            theme,
            cx.listener(|this, _, window, cx| this.cancel_mcp(window, cx)),
        )
        .focus(|style| style)
        .focus_visible(move |style| style.border_color(theme.accent))
        .when(!enabled, |button| button.track_focus(&self.mcp.last));
        let footer = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap_2()
            .child(muted(hint, theme))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .child(cancel)
                    .children(action.map(|label| {
                        if enabled {
                            button(
                                "mcp-confirm",
                                label,
                                Variant::Primary,
                                theme,
                                cx.listener(|this, _, window, cx| this.confirm_mcp(window, cx)),
                            )
                            .track_focus(&self.mcp.last)
                            .focus(|style| style)
                            .focus_visible(move |style| style.border_color(theme.accent))
                            .into_any_element()
                        } else {
                            disabled_button(label, theme).h(px(30.)).into_any_element()
                        }
                    })),
            );
        let width = if self.mcp.confirmation.is_some()
            || matches!(self.mcp.dialog, Some(View::Limits(_) | View::ChoosePreset))
        {
            448.
        } else {
            592.
        };
        Some(
            modal::overlay_with_width(
                title,
                None,
                body,
                footer.into_any_element(),
                &self.mcp.focus,
                &self.mcp.last,
                theme,
                true,
                px(width),
                "McpDialog",
                Some(&self.mcp.scroll),
                cx,
            )
            .id("mcp-overlay")
            .on_action(cx.listener(|this, _: &settings::PageUp, window, _| {
                this.scroll_mcp_page(window, -1.);
            }))
            .on_action(cx.listener(|this, _: &settings::PageDown, window, _| {
                this.scroll_mcp_page(window, 1.);
            }))
            .into_any_element(),
        )
    }

    fn scroll_mcp_page(&self, window: &mut Window, direction: f32) {
        let scroll = &self.mcp.scroll;
        let offset = scroll.offset();
        scroll.set_offset(gpui::point(
            offset.x,
            (offset.y - scroll.bounds().size.height * direction * 0.8).min(px(0.)),
        ));
        window.refresh();
    }

    fn mcp_error(&self, theme: Theme, cx: &Context<Self>) -> Option<Div> {
        let message = self.mcp.config_error.clone()?;
        Some(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .text_color(theme.danger)
                        .text_size(px(12.))
                        .child(message),
                )
                .child(small_button(
                    "reload-mcp",
                    "Reload",
                    Variant::Secondary,
                    theme,
                    cx.listener(|this, _, window, cx| this.reload_mcp_draft(window, cx)),
                )),
        )
    }

    fn reload_mcp_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(View::Profile(_) | View::Limits(_)) = self.mcp.dialog {
            self.finish_mcp(window, cx);
        }
        self.load_mcp(window, cx);
    }

    pub(super) fn close_mcp_settings_popup(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.mcp.select.is_none() {
            return false;
        }
        self.cancel_mcp(window, cx);
        true
    }

    fn clear_mcp_select(&mut self) {
        self.mcp.select = None;
        self.mcp.select_trigger = None;
        self.mcp.choices.clear();
    }

    fn dismiss_mcp_select(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(focus) = self.mcp.select_trigger.take() {
            focus.focus(window, cx);
        }
        self.clear_mcp_select();
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn mcp_select(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        choices: Vec<(String, String)>,
        selected: &str,
        theme: Theme,
        cx: &Context<Self>,
        choose: impl Fn(&mut Self, String, &mut Window, &mut Context<Self>) + Clone + 'static,
    ) -> Div {
        let count = choices.len();
        let selected_index = choices.iter().position(|(value, _)| value == selected);
        let open = self.mcp.select == Some(id);
        let label = label.into();
        let trigger = button(
            id,
            "",
            Variant::Secondary,
            theme,
            cx.listener(move |this, _, window, cx| {
                if this.mcp.select == Some(id) {
                    this.dismiss_mcp_select(window, cx);
                } else {
                    this.mcp.select = Some(id);
                    this.mcp.select_trigger = window.focused(cx);
                    this.mcp.choices = (0..count)
                        .map(|_| cx.focus_handle().tab_stop(true))
                        .collect();
                    if let Some(focus) = this.mcp.choices.get(selected_index.unwrap_or(0)) {
                        focus.focus(window, cx);
                    }
                }
                cx.notify();
            }),
        )
        .debug_selector(move || id.to_owned())
        .aria_label(label.clone())
        .aria_expanded(open)
        .w_full()
        .gap_2()
        .min_w_0()
        .focus(|style| style)
        .focus_visible(move |style| style.border_color(theme.accent))
        .child(div().flex_1().min_w_0().truncate().child(label))
        .child(
            icon(IconName::ChevronDown)
                .size(px(14.))
                .flex_none()
                .text_color(theme.secondary_text),
        );
        div()
            .relative()
            .w_full()
            .min_w_0()
            .child(trigger)
            .when(open, |row| {
                let panel = dropdown::dropdown_panel(format!("{id}-options"), theme)
                    .debug_selector(move || format!("{id}-options"))
                    .role(gpui::Role::Menu)
                    .max_w(px(348.))
                    .on_mouse_down_out(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.dismiss_mcp_select(window, cx);
                    }))
                    .on_action(cx.listener(|this, _: &modal::Next, window, cx| {
                        cx.stop_propagation();
                        this.dismiss_mcp_select(window, cx);
                    }))
                    .on_action(cx.listener(|this, _: &modal::Previous, window, cx| {
                        cx.stop_propagation();
                        this.dismiss_mcp_select(window, cx);
                    }))
                    .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                        let delta = match event.keystroke.key.as_str() {
                            "down" => 1,
                            "up" => -1,
                            _ => return,
                        };
                        let items = &this.mcp.choices;
                        if let Some(current) = items.iter().position(|item| item.is_focused(window))
                        {
                            cx.stop_propagation();
                            let next = (current as isize + delta).rem_euclid(items.len() as isize);
                            items[next as usize].focus(window, cx);
                        }
                    }))
                    .children(choices.into_iter().zip(&self.mcp.choices).enumerate().map(
                        |(index, ((value, label), focus))| {
                            let choose = choose.clone();
                            dropdown::dropdown_item(
                                (id, index),
                                label,
                                value == selected,
                                focus,
                                theme,
                            )
                            .flex_none()
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.dismiss_mcp_select(window, cx);
                                    choose(this, value.clone(), window, cx);
                                },
                            ))
                        },
                    ));
                row.child(
                    gpui::deferred(
                        div()
                            .absolute()
                            .left_0()
                            .top(gpui::relative(1.))
                            .mt(px(dropdown::GAP))
                            .child(gpui::anchored().child(panel)),
                    )
                    .with_priority(1),
                )
            })
    }
}

fn on_segment(
    cx: &Context<Workspace>,
    callback: impl Fn(&mut Workspace, usize, &mut Window, &mut Context<Workspace>) + 'static,
) -> impl Fn(usize, &mut Window, &mut App) + 'static {
    let listener =
        cx.listener(move |this, index: &usize, window, cx| callback(this, *index, window, cx));
    move |index, window, cx| listener(&index, window, cx)
}

fn input(
    cx: &mut Context<Workspace>,
    label: &'static str,
    value: &str,
    placeholder: &'static str,
    mono: bool,
) -> Entity<TextInput> {
    let entity = cx.new(|cx| {
        let input = TextInput::new(value, label, placeholder, false, cx).keyboard_focus_only();
        if mono { input.monospace() } else { input }
    });
    cx.observe(&entity, |_, _, cx| cx.notify()).detach();
    entity
}

fn muted(text: impl Into<SharedString>, theme: Theme) -> Div {
    div()
        .min_w_0()
        .text_size(px(12.))
        .text_color(theme.secondary_text)
        .child(text.into())
}

fn technical(text: impl Into<SharedString>, theme: Theme) -> Div {
    muted(text, theme).font_family(crate::theme::monospace())
}

fn technical_sentence(
    before: &'static str,
    code: &'static str,
    after: &'static str,
    theme: Theme,
) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_baseline()
        .gap_x_1()
        .child(muted(before, theme).flex_none().whitespace_nowrap())
        .child(
            div()
                .flex()
                .flex_none()
                .items_baseline()
                .whitespace_nowrap()
                .child(technical(code, theme).flex_none())
                .child(muted(after, theme).flex_none()),
        )
}

pub(super) enum McpHeaderStatus {
    Profile(String),
    GloballyOff,
    ServerOff,
    ProfileUnavailable,
    ConfigUnavailable,
}

impl McpHeaderStatus {
    fn for_server(config: Option<&McpConfig>, id: &str) -> Self {
        let Some(config) = config else {
            return Self::ConfigUnavailable;
        };
        if !config.enabled {
            return Self::GloballyOff;
        }
        let Some(policy) = config.servers.get(id) else {
            return Self::ServerOff;
        };
        if policy.availability == ServerAvailability::Disabled {
            return Self::ServerOff;
        }
        presets::resolve_profile(config, &policy.profile_id)
            .map(|profile| Self::Profile(profile.name))
            .unwrap_or(Self::ProfileUnavailable)
    }

    pub(super) fn is_visible(&self) -> bool {
        !matches!(self, Self::GloballyOff)
    }

    fn label(&self) -> &str {
        match self {
            Self::Profile(name) => name,
            _ => "Off",
        }
    }

    pub(super) fn button_label(&self) -> String {
        format!("MCP: {}", self.label())
    }

    fn is_off(&self) -> bool {
        !matches!(self, Self::Profile(_))
    }

    fn tooltip(&self) -> String {
        match self {
            Self::Profile(name) => format!("MCP access for this server: {name} profile"),
            Self::GloballyOff => "MCP server is turned off in Settings".into(),
            Self::ServerOff => "MCP is off for this server".into(),
            Self::ProfileUnavailable => {
                "MCP permission profile for this server is unavailable".into()
            }
            Self::ConfigUnavailable => "MCP settings are unavailable".into(),
        }
    }
}

fn heading(text: impl Into<SharedString>) -> Div {
    div().font_weight(FontWeight::MEDIUM).child(text.into())
}

fn tone_color(tone: Tone, theme: Theme) -> gpui::Rgba {
    match tone {
        Tone::Neutral => theme.secondary_text,
        Tone::Success => theme.success,
        Tone::Warning => theme.warning,
        Tone::Danger => theme.danger,
    }
}

fn badge(text: impl Into<SharedString>, tone: Tone, theme: Theme) -> Div {
    div()
        .flex_none()
        .rounded(px(5.))
        .px_1()
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if tone == Tone::Neutral {
            theme.text
        } else {
            tone_color(tone, theme)
        })
        .bg(match tone {
            Tone::Neutral => theme.selection,
            Tone::Success => theme.hover,
            Tone::Warning => theme.warning_bg,
            Tone::Danger => theme.danger_bg,
        })
        .truncate()
        .child(text.into())
}

fn ellipsis(id: impl Into<ElementId>, text: String, theme: Theme) -> Stateful<Div> {
    let text: SharedString = text.into();
    div()
        .id(id)
        .min_w_0()
        .truncate()
        .text_size(px(12.))
        .text_color(theme.secondary_text)
        .tooltip({
            let text = text.clone();
            move |_, cx| cx.new(|_| Tooltip(text.clone())).into()
        })
        .child(text)
}

fn disabled_button(label: &'static str, theme: Theme) -> Stateful<Div> {
    div()
        .id(label)
        .role(gpui::Role::Button)
        .aria_description("Unavailable")
        .flex_none()
        .flex()
        .items_center()
        .h(px(24.))
        .px_2()
        .rounded(px(6.))
        .border_1()
        .border_color(theme.border)
        .text_color(theme.secondary_text)
        .opacity(0.65)
        .child(label)
}

fn small(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    theme: Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    small_button(id, label, Variant::Secondary, theme, on_click)
        .focus(|style| style)
        .focus_visible(move |style| style.border_color(theme.accent))
}

fn stack() -> Div {
    div().min_w_0().flex().flex_col().gap_2()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Modifiers, TestAppContext, VisualTestContext, point, size};
    use vela_core::{Auth, config::Server};

    const SERVER: &str = "server";

    fn config(availability: ServerAvailability, profile_id: &str) -> McpConfig {
        McpConfig {
            enabled: true,
            servers: [(
                SERVER.into(),
                ServerMcpPolicy {
                    availability,
                    profile_id: profile_id.into(),
                    ..Default::default()
                },
            )]
            .into(),
            ..Default::default()
        }
    }

    #[test]
    fn header_uses_the_builtin_and_full_custom_profile_names() {
        let mut config = config(ServerAvailability::ConnectedOnly, "readonly");
        let status = McpHeaderStatus::for_server(Some(&config), SERVER);
        assert_eq!(status.label(), "Read Only");
        assert_eq!(
            status.tooltip(),
            "MCP access for this server: Read Only profile"
        );
        assert!(!status.is_off());

        let name = "Read Only Access for the Production Infrastructure Team";
        config.profiles.push(PermissionProfile {
            id: "custom".into(),
            name: name.into(),
            ..Default::default()
        });
        config.servers.get_mut(SERVER).unwrap().profile_id = "custom".into();
        let status = McpHeaderStatus::for_server(Some(&config), SERVER);
        assert_eq!(status.label(), name);
        assert_eq!(
            status.tooltip(),
            format!("MCP access for this server: {name} profile")
        );
        assert!(!status.is_off());
    }

    #[test]
    fn header_hides_only_globally_off_and_keeps_inactive_signals() {
        let disabled = config(ServerAvailability::Disabled, "readonly");
        let globally_off = McpConfig {
            enabled: false,
            ..disabled.clone()
        };
        let no_policy = McpConfig {
            enabled: true,
            ..Default::default()
        };
        let missing_profile = config(ServerAvailability::ConnectedOnly, "missing");
        for (config, tooltip) in [
            (Some(&globally_off), "MCP server is turned off in Settings"),
            (Some(&disabled), "MCP is off for this server"),
            (Some(&no_policy), "MCP is off for this server"),
            (
                Some(&missing_profile),
                "MCP permission profile for this server is unavailable",
            ),
            (None, "MCP settings are unavailable"),
        ] {
            let status = McpHeaderStatus::for_server(config, SERVER);
            assert_eq!(status.label(), "Off");
            assert_eq!(status.tooltip(), tooltip);
            assert!(status.is_off());
            assert_eq!(
                status.is_visible(),
                tooltip != "MCP server is turned off in Settings"
            );
        }
    }

    fn press(cx: &mut VisualTestContext, key: &'static str) {
        cx.simulate_keystrokes(key);
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse(key).unwrap(),
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn harness_modal_opens_with_apply_disabled_and_closes_with_escape(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        crate::dev::TEST_CONFIG.with(|path| *path.borrow_mut() = Some(dir.path().to_owned()));
        cx.update(crate::workspace::bind_keys);
        let (view, cx) =
            cx.add_window_view(|window, cx| Workspace::new(None, None, None, window, cx));
        cx.run_until_parked();
        view.update_in(cx, |this, window, cx| {
            this.open_mcp_harnesses(window, cx);
            assert!(matches!(this.mcp.dialog, Some(View::Harnesses)));
            assert!(!this.mcp.pending.can_apply(false));
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("escape");
        view.update(cx, |this, _| assert!(!this.mcp.is_open()));
    }

    fn open_server_sheet(
        cx: &mut TestAppContext,
    ) -> (tempfile::TempDir, Entity<Workspace>, &mut VisualTestContext) {
        let dir = tempfile::tempdir().unwrap();
        vela_core::config::save(
            dir.path(),
            vec![Server {
                id: "fixture".into(),
                name: "Fixture".into(),
                host: "example.test".into(),
                user: "deploy".into(),
                port: 22,
                auth: Auth::Password,
                initial_remote_path: None,
                pinned: false,
                icon: None,
            }],
        )
        .unwrap();
        crate::dev::TEST_CONFIG.with(|path| *path.borrow_mut() = Some(dir.path().to_owned()));
        cx.update(crate::workspace::bind_keys);
        let (view, cx) =
            cx.add_window_view(|window, cx| Workspace::new(None, None, None, window, cx));
        cx.run_until_parked();
        view.update_in(cx, |this, window, cx| {
            this.open_mcp_server("fixture".into(), window, cx)
        });
        cx.run_until_parked();
        (dir, view, cx)
    }

    #[gpui::test]
    fn global_switch_updates_header_and_menu_without_restart(cx: &mut TestAppContext) {
        let (_dir, view, cx) = open_server_sheet(cx);
        view.update_in(cx, |this, window, cx| {
            this.mcp.dialog = None;
            this.select("fixture");
            this.save_mcp(window, cx, false, |config| config.enabled = true);
        });
        cx.run_until_parked();
        for enabled in [true, false, true] {
            view.update_in(cx, |this, window, cx| {
                this.save_mcp(window, cx, false, |config| config.enabled = enabled);
            });
            cx.run_until_parked();
            assert_eq!(cx.debug_bounds("open-server-mcp").is_some(), enabled);
            view.update_in(cx, |this, window, cx| {
                this.open_row_menu("fixture", gpui::point(px(100.), px(100.)), window, cx);
            });
            cx.run_until_parked();
            assert_eq!(cx.debug_bounds("row-menu-mcp").is_some(), enabled);
            let (first, last) = view.read_with(cx, |this, _| {
                let menu = this.row_menu.as_ref().unwrap();
                (menu.first.clone(), menu.last.clone())
            });
            press(cx, "shift-tab");
            cx.update(|window, cx| assert_eq!(window.focused(cx), Some(last.clone())));
            press(cx, "tab");
            cx.update(|window, cx| assert_eq!(window.focused(cx), Some(first.clone())));
            for _ in 0..if enabled { 5 } else { 4 } {
                press(cx, "tab");
            }
            cx.update(|window, cx| assert_eq!(window.focused(cx), Some(last)));
            press(cx, "tab");
            cx.update(|window, cx| assert_eq!(window.focused(cx), Some(first)));
            press(cx, "escape");
        }
    }

    #[gpui::test]
    fn server_sheet_requires_changes_and_confirms_discard(cx: &mut TestAppContext) {
        let (dir, view, cx) = open_server_sheet(cx);
        view.update(cx, |this, cx| {
            let Some(View::Server(draft)) = &mut this.mcp.dialog else {
                panic!("no server view")
            };
            assert_eq!(draft.policy.allowed_remote_paths, ["/**"]);
            assert_eq!(draft.policy.profile_id, "readonly");
            assert!(!this.mcp_has_draft_changes(cx));
        });
        cx.simulate_keystrokes("escape");
        view.update_in(cx, |this, window, cx| {
            assert!(!this.mcp.is_open());
            this.open_mcp_server("fixture".into(), window, cx);
        });
        cx.run_until_parked();
        view.update(cx, |this, cx| {
            let Some(View::Server(draft)) = &mut this.mcp.dialog else {
                panic!("no server view")
            };
            draft.policy.hide_server_identity = Some(false);
            cx.notify();
        });
        cx.simulate_keystrokes("escape");
        view.update_in(cx, |this, window, cx| {
            assert!(matches!(this.mcp.confirmation, Some(Confirmation::Discard)));
            this.confirm_mcp(window, cx);
            assert!(!this.mcp.is_open());
        });
        assert!(!dir.path().join(vela_mcp::config::CONFIG_FILE_NAME).exists());
    }

    #[gpui::test]
    fn server_sheet_menu_floats_and_restores_trigger_focus(cx: &mut TestAppContext) {
        let (_dir, view, cx) = open_server_sheet(cx);
        cx.simulate_resize(size(px(640.), px(560.)));
        cx.run_until_parked();
        let trigger = cx.debug_bounds("mcp-server-profile").unwrap();
        let folders = cx.debug_bounds("mcp-folder-scope").unwrap();
        cx.simulate_click(trigger.center(), Modifiers::none());
        let panel = cx.debug_bounds("mcp-server-profile-options").unwrap();
        assert!(panel.top() >= px(0.) && panel.bottom() <= px(560.));
        assert_eq!(cx.debug_bounds("mcp-server-profile"), Some(trigger));
        assert_eq!(cx.debug_bounds("mcp-folder-scope"), Some(folders));
        let trigger_focus = view.read_with(cx, |this, _| {
            this.mcp.select_trigger.clone().expect("trigger focus")
        });

        press(cx, "down");
        press(cx, "enter");
        view.update_in(cx, |this, window, _| {
            let Some(View::Server(draft)) = &this.mcp.dialog else {
                panic!("no server view")
            };
            assert_eq!(draft.policy.profile_id, "supervised");
            assert!(trigger_focus.is_focused(window));
        });
        assert!(cx.debug_bounds("mcp-server-profile-options").is_none());

        press(cx, "space");
        assert!(cx.debug_bounds("mcp-server-profile-options").is_some());
        cx.simulate_keystrokes("escape");
        assert!(cx.debug_bounds("mcp-server-profile-options").is_none());
        cx.update(|window, _| assert!(trigger_focus.is_focused(window)));

        press(cx, "enter");
        assert!(cx.debug_bounds("mcp-server-profile-options").is_some());
        cx.simulate_click(point(px(5.), px(5.)), Modifiers::none());
        assert!(cx.debug_bounds("mcp-server-profile-options").is_none());
        cx.update(|window, _| assert!(trigger_focus.is_focused(window)));
    }

    #[gpui::test]
    fn folder_scope_preserves_the_editor_and_advanced_defaults_to_closed(cx: &mut TestAppContext) {
        let (_dir, view, cx) = open_server_sheet(cx);
        let scope = cx.debug_bounds("mcp-folder-scope").unwrap();
        let toggle = cx.debug_bounds("mcp-advanced-toggle").unwrap();
        assert!(cx.debug_bounds("mcp-exec").is_none());
        cx.simulate_click(toggle.center(), Modifiers::none());
        assert!(cx.debug_bounds("mcp-exec").is_some());
        assert!(cx.debug_bounds("Allowed Commands-add").is_some());
        press(cx, "space");
        assert!(cx.debug_bounds("mcp-exec").is_none());
        view.update(cx, |this, cx| assert!(!this.mcp_has_draft_changes(cx)));

        let select_at = |x, scope: gpui::Bounds<_>, cx: &mut VisualTestContext| {
            cx.simulate_click(point(x, scope.center().y), Modifiers::none());
        };
        assert!(cx.debug_bounds("Allowed Folders-add").is_none());
        select_at(scope.left() + px(8.), scope, cx);
        view.update(cx, |this, _| {
            let Some(View::Server(draft)) = &this.mcp.dialog else {
                panic!("no server view")
            };
            assert_eq!(draft.policy.allowed_remote_paths, ["/**"]);
        });
        let scope = cx.debug_bounds("mcp-folder-scope").unwrap();
        select_at(scope.right() - px(8.), scope, cx);
        assert!(cx.debug_bounds("Allowed Folders-add").is_some());
        view.update(cx, |this, cx| assert!(this.mcp_has_draft_changes(cx)));
        let scope = cx.debug_bounds("mcp-folder-scope").unwrap();
        select_at(scope.left() + px(8.), scope, cx);
        assert!(cx.debug_bounds("Allowed Folders-add").is_none());
        view.update(cx, |this, cx| assert!(!this.mcp_has_draft_changes(cx)));
    }

    #[gpui::test]
    fn settings_rows_put_the_text_beside_the_control_and_wrap_it_when_narrow(
        cx: &mut TestAppContext,
    ) {
        let (_dir, _view, cx) = open_server_sheet(cx);
        let bounds = |selector: &'static str, cx: &mut VisualTestContext| {
            cx.debug_bounds(selector)
                .unwrap_or_else(|| panic!("No element {selector}"))
        };
        // Label and description share one column, with the control beside it,
        // centred vertically; no divider sits between label and description.
        for (row, control) in [
            ("Permission", "mcp-server-profile"),
            ("Folders", "mcp-folder-scope"),
        ] {
            let row_id: &'static str = Box::leak(format!("mcp-row:{row}").into_boxed_str());
            let text_id: &'static str = Box::leak(format!("mcp-row-text:{row}").into_boxed_str());
            let (container, text, control) =
                (bounds(row_id, cx), bounds(text_id, cx), bounds(control, cx));
            assert!(text.size.height > px(30.), "{row} has a description");
            assert!(
                control.left() >= text.right(),
                "{row}: {text:?} {control:?}"
            );
            assert!((control.center().y - text.center().y).abs() <= px(1.));
            assert!(control.right() <= container.right());
        }

        // In a narrow window the control drops below the text, aligned to the end.
        cx.simulate_resize(size(px(430.), px(900.)));
        cx.run_until_parked();
        for (row, control) in [
            ("Permission", "mcp-server-profile"),
            ("Folders", "mcp-folder-scope"),
        ] {
            let row_id: &'static str = Box::leak(format!("mcp-row:{row}").into_boxed_str());
            let text_id: &'static str = Box::leak(format!("mcp-row-text:{row}").into_boxed_str());
            let (container, text, control) =
                (bounds(row_id, cx), bounds(text_id, cx), bounds(control, cx));
            assert!(
                control.top() >= text.bottom(),
                "{row}: {text:?} {control:?}"
            );
            assert!(
                control.left() >= container.left(),
                "{row}: {container:?} {text:?} {control:?}"
            );
            assert!(control.right() <= container.right());
            assert!(container.right() - control.right() <= px(13.));
        }
    }

    #[gpui::test]
    fn profile_editor_rows_follow_the_same_text_and_control_layout(cx: &mut TestAppContext) {
        let (_dir, view, cx) = open_server_sheet(cx);
        view.update_in(cx, |this, window, cx| {
            this.mcp.dialog = None;
            this.open_mcp_profile("development".into(), true, window, cx);
        });
        cx.run_until_parked();
        let bounds = |selector: &'static str, cx: &mut VisualTestContext| {
            cx.debug_bounds(selector)
                .unwrap_or_else(|| panic!("No element {selector}"))
        };
        assert!(cx.debug_bounds("fs_write").is_none());
        view.update(cx, |this, cx| {
            let Some(View::Profile(draft)) = &mut this.mcp.dialog else {
                panic!("no profile editor")
            };
            draft.profile.fs_write = vela_mcp::Decision::Ask;
            cx.notify();
        });
        cx.run_until_parked();
        let (row, text, control) = (
            bounds("mcp-row:Change files", cx),
            bounds("mcp-row-text:Change files", cx),
            bounds("mcp-category-change", cx),
        );
        assert!(text.size.height > px(30.), "{text:?}");
        assert!(control.left() >= text.right(), "{text:?} {control:?}");
        assert!((control.center().y - text.center().y).abs() <= px(1.));
        assert!(control.right() <= row.right());
        let toggle = bounds("mcp-profile-advanced", cx);
        cx.simulate_click(toggle.center(), Modifiers::none());
        assert!(cx.debug_bounds("fs_write").is_some());
        press(cx, "space");
        assert!(cx.debug_bounds("fs_write").is_none());
    }
}
