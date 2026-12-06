#[path = "edits_view.rs"]
mod edits_view;
#[path = "mcp_view.rs"]
mod mcp_view;
#[path = "settings_view.rs"]
mod settings_view;
#[path = "terminal_workspace.rs"]
mod terminal_workspace;

use edits_view::{EditDialog, Edits};
use vela_core::{
    edit::{Index, Target},
    settings::Settings,
};

use std::{
    cell::Cell,
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    Animation, AnimationExt, AnyElement, AppContext, Context, Entity, FocusHandle, Focusable,
    FontWeight, KeyBinding, PathPromptOptions, Render, Role, Window, WindowBackgroundAppearance,
    actions, div, ease_out_quint, prelude::*, px,
};
use vela_core::{
    Auth, Client, ConnectCancel, ConnectionSpec, Error, Session,
    agent::{self, AgentError, AgentKey},
    askpass,
    config::{self, Server},
};

use crate::{
    appearance::{Appearance, Loaded},
    components::{
        button::{Variant, button, icon_text_button},
        modal, motion,
        text_input::TextInput,
    },
    dev,
    external_terminal::{self, ExternalTerminals},
    file_workspace::{
        HEADER_BUTTON_CHROME, MCP_LABEL_MAX, Panes, SessionHeaderLayout, SessionView,
        header_text_width, session_action_button, session_identity_width, session_switch,
    },
    form::{Errors, Field, Form},
    icons::{IconName, icon},
    left_pane::LeftPicker,
    pane::{FilesChanged, Pane, PaneMemory, icon_button},
    sidebar::{self, RowAction, RowMenu, ServerReorder},
    terminal::{copy_on_select, font_size},
    theme::Theme,
};

actions!(
    workspace,
    [
        Next,
        Previous,
        DismissMenu,
        ToggleSidebar,
        OpenSettings,
        ShowFiles,
        ShowTerminal,
        NewTerminal,
        CloseTerminal,
        NextTerminal,
        PreviousTerminal
    ]
);

pub fn bind_keys(cx: &mut gpui::App) {
    mcp_view::bind(cx);
    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("cmd-t", NewTerminal, Some("Terminal")),
        KeyBinding::new("cmd-w", CloseTerminal, Some("Terminal")),
        KeyBinding::new("cmd-shift-]", NextTerminal, Some("Terminal")),
        KeyBinding::new("cmd-shift-[", PreviousTerminal, Some("Terminal")),
    ]);
    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([
        KeyBinding::new("ctrl-shift-t", NewTerminal, Some("Terminal")),
        KeyBinding::new("ctrl-shift-w", CloseTerminal, Some("Terminal")),
        KeyBinding::new("ctrl-pagedown", NextTerminal, Some("Terminal")),
        KeyBinding::new("ctrl-pageup", PreviousTerminal, Some("Terminal")),
    ]);
    cx.bind_keys([
        KeyBinding::new("ctrl-tab", NextTerminal, Some("Terminal")),
        KeyBinding::new("ctrl-shift-tab", PreviousTerminal, Some("Terminal")),
    ]);
    cx.bind_keys([
        crate::keybindings::binding(cx, "secondary-1", ShowFiles, Some("Workspace")),
        crate::keybindings::binding(cx, "secondary-2", ShowTerminal, Some("Workspace")),
        crate::keybindings::binding(cx, "secondary-,", OpenSettings, Some("Workspace")),
        KeyBinding::new("tab", Next, Some("Workspace")),
        KeyBinding::new("shift-tab", Previous, Some("Workspace")),
        KeyBinding::new("escape", DismissMenu, Some("Workspace")),
        KeyBinding::new(
            "escape",
            crate::components::dropdown::Dismiss,
            Some("LeftSourceMenu"),
        ),
        KeyBinding::new("tab", modal::Next, Some("LeftSourceMenu")),
        KeyBinding::new("shift-tab", modal::Previous, Some("LeftSourceMenu")),
        KeyBinding::new(
            "escape",
            crate::components::dropdown::Dismiss,
            Some("SettingsMenu"),
        ),
        crate::keybindings::binding(cx, "secondary-s", ToggleSidebar, Some("Workspace")),
        KeyBinding::new("tab", modal::Next, Some("RowMenu")),
        KeyBinding::new("down", modal::Next, Some("RowMenu")),
        KeyBinding::new("shift-tab", modal::Previous, Some("RowMenu")),
        KeyBinding::new("up", modal::Previous, Some("RowMenu")),
        KeyBinding::new("tab", modal::Next, Some("ThemeEditor")),
        KeyBinding::new("shift-tab", modal::Previous, Some("ThemeEditor")),
        KeyBinding::new("tab", modal::Next, Some("Dialog")),
        KeyBinding::new("shift-tab", modal::Previous, Some("Dialog")),
        KeyBinding::new("enter", modal::Confirm, Some("Dialog")),
        KeyBinding::new("escape", modal::Cancel, Some("Dialog")),
    ]);
}

/// A connection stays cancellable for seven seconds, so a failed host does not
/// show a destructive action before the user has had time to read the state.
const CONNECT_CANCEL_DELAY: Duration = Duration::from_secs(7);

pub enum Connection {
    Connecting {
        attempt: u64,
        cancel: ConnectCancel,
        can_cancel: bool,
    },
    Connected {
        session: Session,
        panes: Box<Panes>,
    },
    Disconnecting,
    Error(Error),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum UpdateState {
    #[default]
    Idle,
    Checking,
    Available {
        release: vela_core::updater::ReleaseInfo,
        error: Option<String>,
    },
    Installing {
        release: vela_core::updater::ReleaseInfo,
        progress: f32,
    },
}

struct Prompt {
    request: askpass::Request,
    input: Option<Entity<TextInput>>,
    rejected: bool,
}

enum Dialog {
    Form(Box<Form>),
    Delete(String),
    Prompt(Prompt),
    Edit(EditDialog),
    DeleteTheme(String),
    EmptyEdits,
    Update,
}

pub struct Workspace {
    pub servers: Vec<Server>,
    pub selected: Option<String>,
    pub connections: HashMap<String, Connection>,
    pub row_menu: Option<RowMenu>,
    pub dir: Option<PathBuf>,
    pub saving: bool,
    pub update_state: UpdateState,
    pub update_tooltip: (gpui::SharedString, gpui::SharedString),
    update_check: Option<gpui::Task<()>>,
    /// The card being dragged in the server list, until the drag ends.
    pub reorder: Option<ServerReorder>,
    /// A card that just left a drag, with the y where it was let go and when.
    /// Its row starts there and glides into its slot.
    settle: Option<(String, f32, Instant)>,
    key_requests: u64,
    edits: Edits,
    settings: Settings,
    terminal_config_generation: u64,
    settings_error: Option<String>,
    settings_page: settings_view::SettingsPage,
    mcp: mcp_view::McpView,
    mcp_live: mcp_view::Live,
    window_background: Option<WindowBackgroundAppearance>,
    loading: bool,
    sidebar_visible: Rc<Cell<bool>>,
    pane_memory: HashMap<String, PaneMemory>,
    pub(crate) left_sources: HashMap<String, String>,
    quitting: bool,
    config_error: Option<&'static str>,
    connect_attempts: u64,
    client: Option<Client>,
    agent_socket: String,
    warnings: HashMap<String, String>,
    show_stderr: bool,
    dialog: Option<Dialog>,
    prompts: VecDeque<askpass::Request>,
    password_attempts: HashMap<String, u32>,
    focus: FocusHandle,
    dialog_focus: FocusHandle,
    confirm_focus: FocusHandle,
    previous_focus: Option<FocusHandle>,
    prompt_task: Option<gpui::Task<()>>,
    trace_startup: Option<Instant>,
    font_size_generation: u64,
}

/// The socket used when a server does not set its own: the global setting
/// first, then the Bitwarden socket detected at startup.
fn spec_with_socket(
    server: &Server,
    global: Option<&Path>,
    detected: Option<&Path>,
) -> ConnectionSpec {
    let mut spec = server.connection_spec();
    if matches!(
        server.auth,
        Auth::Agent {
            agent_socket: None,
            ..
        }
    ) && let Some(socket) = global.or(detected)
        && let Auth::Agent { agent_socket, .. } = &mut spec.auth
    {
        *agent_socket = Some(socket.to_owned());
    }
    spec
}

/// Fills a missing agent socket from a freshly detected one, leaving an
/// explicit socket untouched. Returns the socket that was filled in.
fn fill_detected_socket(spec: &mut ConnectionSpec, detected: Option<&Path>) -> Option<PathBuf> {
    if !matches!(
        spec.auth,
        Auth::Agent {
            agent_socket: None,
            ..
        }
    ) {
        return None;
    }
    let socket = detected.map(Path::to_owned);
    if let Auth::Agent { agent_socket, .. } = &mut spec.auth {
        *agent_socket = socket.clone();
    }
    socket
}

/// Detects the Bitwarden socket off the main thread and fills the spec when
/// its agent socket is still unset. Returns the socket that was filled in.
async fn redetect_socket(
    spec: &mut ConnectionSpec,
    executor: &gpui::BackgroundExecutor,
) -> Option<PathBuf> {
    if !matches!(
        spec.auth,
        Auth::Agent {
            agent_socket: None,
            ..
        }
    ) {
        return None;
    }
    let detected = executor
        .spawn(async { vela_core::bitwarden_agent_sockets().into_iter().next() })
        .await;
    fill_detected_socket(spec, detected.as_deref())
}

impl Workspace {
    pub fn new(
        client: Option<Client>,
        trace_startup: Option<Instant>,
        loaded: Option<Loaded>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        if cx.try_global::<Appearance>().is_none() {
            cx.set_global(Appearance::default());
        }
        let preloaded = loaded.is_some();
        let (settings, settings_error) =
            loaded.map_or_else(|| (Settings::default(), None), |loaded| loaded.install(cx));
        cx.set_global(crate::file_layout::FileLayout {
            settings: settings.files,
            ..Default::default()
        });
        let mut last_commit = 0;
        cx.observe_global::<crate::file_layout::FileLayout>(move |_, cx| {
            let layout = cx.global::<crate::file_layout::FileLayout>();
            if layout.commit == last_commit {
                return;
            }
            last_commit = layout.commit;
            cx.spawn(async move |this, cx| {
                let _ = this.update_in(cx, |this, window, cx| {
                    let mut next = this.settings.clone();
                    next.files = cx.global::<crate::file_layout::FileLayout>().settings;
                    this.save_settings(next, window, cx);
                });
            })
            .detach();
        })
        .detach();
        font_size::apply_saved(settings.terminal_font_size, cx);
        copy_on_select::set(settings.terminal_copy_on_select, cx);
        cx.observe_global::<font_size::FontSize>(|this, cx| {
            let size = cx.global::<font_size::FontSize>().override_size;
            if font_size::dev_override(cx) || this.settings.terminal_font_size == size {
                cx.notify();
                return;
            }
            this.settings.terminal_font_size = size;
            this.font_size_generation = this.font_size_generation.wrapping_add(1);
            let generation = this.font_size_generation;
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                let _ = this.update_in(cx, |this, window, cx| {
                    if this.font_size_generation != generation {
                        return;
                    }
                    this.save_settings(this.settings.clone(), window, cx);
                });
            })
            .detach();
            cx.notify();
        })
        .detach();
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let prompt_task = client.clone().map(|client| {
            cx.spawn_in(window, async move |this, cx| {
                while let Some(request) = client.next_prompt().await {
                    if this
                        .update_in(cx, |this, window, cx| {
                            this.prompts.push_back(request);
                            if matches!(&this.dialog, Some(Dialog::Prompt(prompt)) if !prompt.request.is_pending()) {
                                this.finish_dialog(window, cx);
                            } else {
                                this.show_next_prompt(window, cx);
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
        });
        let load = cx.background_executor().spawn(async move {
            let dir = dev::config_directory()?;
            let servers = config::load(&dir)?;
            let agent = vela_core::bitwarden_agent_sockets().into_iter().next();
            let index = dev::edit_root().and_then(|root| Index::load(dir.clone(), root));
            let loaded = (!preloaded).then(|| Loaded::read(&dir));
            let terminals = external_terminal::detect();
            Ok::<_, std::io::Error>((dir, servers, agent, index, loaded, terminals))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = load.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.loading = false;
                match result {
                    Ok((dir, servers, agent, index, loaded, terminals)) => {
                        this.load_edits(index, window, cx);
                        if let Some(loaded) = loaded {
                            (this.settings, this.settings_error) = loaded.install(cx);
                            cx.global_mut::<crate::file_layout::FileLayout>().settings = this.settings.files;
                            font_size::apply_saved(this.settings.terminal_font_size, cx);
                            copy_on_select::set(this.settings.terminal_copy_on_select, cx);
                        }
                        cx.set_global(ExternalTerminals {
                            installed: terminals,
                            preferred: this.settings.external_terminal.clone(),
                        });
                        this.read_terminal_config(window, cx);
                        this.selected = servers.first().map(|server| server.id.clone());
                        this.dir = Some(dir);
                        this.servers = servers;
                        this.agent_socket = agent.map_or_else(String::new, |path| path.to_string_lossy().into_owned());
                        this.migrate_default_socket(window, cx);
                        if let Some(state) = dev::server_state()
                            && let Some(id) = this.selected.clone()
                        {
                            let connection = match state {
                                dev::ServerState::Connecting => Connection::Connecting {
                                    attempt: 0,
                                    cancel: ConnectCancel::new(),
                                    can_cancel: false,
                                },
                                dev::ServerState::ConnectingCancel => Connection::Connecting {
                                    attempt: 0,
                                    cancel: ConnectCancel::new(),
                                    can_cancel: true,
                                },
                                dev::ServerState::Error | dev::ServerState::ErrorDetails => {
                                    this.show_stderr = state == dev::ServerState::ErrorDetails;
                                    Connection::Error(Error::ConnectFailed {
                                        status: None,
                                        stderr: "ssh: connect to host 127.0.0.1 port 2222: Connection refused\n\nSimulated SSH master diagnostics\nSecond diagnostic line".into(),
                                    })
                                }
                                dev::ServerState::ErrorAuth => Connection::Error(Error::AuthFailed {
                                    status: exit_status_one(),
                                    stderr: "Permission denied (publickey,password).".into(),
                                }),
                            };
                            this.connections.insert(id, connection);
                        }
                        if let Some(preview) = dev::update_state() {
                            let fake_release = || vela_core::updater::ReleaseInfo {
                                version: "0.2.0".into(),
                                is_prerelease: false,
                                is_downgrade: false,
                                tag: "v0.2.0".into(),
                                asset: "vela-0.2.0-preview.tar.gz".into(),
                                url: String::new(),
                                sig_url: String::new(),
                                sha256: "0".repeat(64),
                                size: 1024,
                                notes_url: None,
                                changelog: Some("## What's changed\n- Improved sidebar update controls\n- Imported preferences and pending edits from vSCP".into()),
                            };
                            this.set_update_state(match preview {
                                dev::UpdatePreview::Checking => UpdateState::Checking,
                                dev::UpdatePreview::Available | dev::UpdatePreview::Confirm => UpdateState::Available {
                                    release: fake_release(),
                                    error: None,
                                },
                                dev::UpdatePreview::Installing(progress) => {
                                    UpdateState::Installing {
                                        release: fake_release(),
                                        progress,
                                    }
                                }
                                dev::UpdatePreview::Error => UpdateState::Available {
                                    release: fake_release(),
                                    error: Some("Couldn't download the update.".into()),
                                },
                            });
                            if preview == dev::UpdatePreview::Confirm {
                                this.confirm_update(window, cx);
                            }
                        }
                        if !cfg!(test)
                            && should_check_updates_on_launch(dev::update_state().is_some())
                        {
                            this.check_for_updates(window, cx);
                        }
                        if let Some(name) = dev::autoconnect()
                            && let Some(server) = this.servers.iter().find(|server| server.display_name() == name)
                        {
                            let id = server.id.clone();
                            this.select(&id);
                            this.connect(&id, window, cx);
                        }
                        if let Some(name) = dev::row_menu()
                            && let Some(server) = this.servers.iter().find(|server| server.display_name() == name)
                        {
                            let id = server.id.clone();
                            this.select(&id);
                            if let Some(mut position) = sidebar::row_centre(&this.servers, &id) {
                                position.y += titlebar_height(window);
                                this.open_row_menu(&id, position, window, cx);
                            }
                        }
                        if let Some((name, dy)) = dev::drag()
                            && let Some(server) = this.servers.iter().find(|server| server.display_name() == name)
                        {
                            let id = server.id.clone();
                            this.hold_reorder(&id, dy, cx);
                        }
                        match dev::form() {
                            Some(dev::FormRequest::New) => this.open_form(None, window, cx),
                            Some(dev::FormRequest::Edit(name)) => {
                                let id = this.servers.iter().find(|server| server.display_name() == name).map(|server| server.id.clone());
                                if let Some(id) = id {
                                    this.open_form(Some(&id), window, cx);
                                }
                            }
                            Some(dev::FormRequest::Duplicate(name)) => {
                                let id = this.servers.iter().find(|server| server.display_name() == name).map(|server| server.id.clone());
                                if let Some(id) = id {
                                    this.open_duplicate_form(&id, window, cx);
                                }
                            }
                            None => {}
                        }
                        this.dev_open_settings(window, cx);
                        this.load_mcp(window, cx);
                        this.dev_open_mcp(window, cx);
                        if dev::prompt().as_deref() == Some("password-rejected") {
                            #[cfg(feature = "dev")]
                            {
                                this.password_attempts.insert("example".into(), 1);
                                this.prompts.push_back(askpass::Request::fake(
                                    "example",
                                    "Password for 'example':",
                                    askpass::Kind::Password,
                                ));
                                this.show_next_prompt(window, cx);
                            }
                        }
                    }
                    Err(err) => {
                        let message = if err.kind() == std::io::ErrorKind::InvalidData {
                            "servers.toml contains errors. Fix them before editing servers in Vela."
                        } else {
                            "Couldn't read the server configuration."
                        };
                        this.config_error = Some(message);
                    }
                }
                cx.notify();
            });
        }).detach();
        cx.observe_window_appearance(window, |_, _, cx| cx.notify())
            .detach();
        // The setting can change while the app runs, so read it when the window is activated.
        cx.observe_window_activation(window, |_, window, cx| {
            if window.is_window_active() {
                cx.set_reduce_motion(crate::accessibility::reduce_motion());
                let reduced = crate::accessibility::reduce_transparency();
                if reduced != cx.global::<Appearance>().reduce_transparency {
                    cx.global_mut::<Appearance>().reduce_transparency = reduced;
                    cx.refresh_windows();
                }
            }
        })
        .detach();
        cx.on_app_quit(|this, cx| {
            let cleanup = (!this.quitting).then(|| crate::pane::finder::quit_cleanup(cx));
            let shutdown = this.shutdown(cx);
            async move {
                shutdown.await;
                if let Some(cleanup) = cleanup {
                    cleanup();
                }
            }
        })
        .detach();

        Self {
            servers: Vec::new(),
            selected: None,
            connections: HashMap::new(),
            row_menu: None,
            dir: None,
            saving: false,
            update_state: UpdateState::Idle,
            update_tooltip: sidebar::format_update_tooltip(&UpdateState::Idle),
            update_check: None,
            reorder: None,
            settle: None,
            key_requests: 0,
            edits: Edits::default(),
            settings,
            terminal_config_generation: 0,
            settings_error,
            settings_page: settings_view::SettingsPage::new(cx),
            mcp: mcp_view::McpView::new(cx),
            mcp_live: mcp_view::Live::default(),
            window_background: None,
            loading: true,
            sidebar_visible: Rc::new(Cell::new(!dev::hide_sidebar())),
            pane_memory: HashMap::new(),
            left_sources: HashMap::new(),
            quitting: false,
            config_error: None,
            connect_attempts: 0,
            client,
            agent_socket: String::new(),
            warnings: HashMap::new(),
            show_stderr: false,
            dialog: None,
            prompts: VecDeque::new(),
            password_attempts: HashMap::new(),
            focus,
            dialog_focus: cx.focus_handle(),
            confirm_focus: cx.focus_handle(),
            previous_focus: None,
            prompt_task,
            trace_startup,
            font_size_generation: 0,
        }
    }

    fn shutdown(&mut self, cx: &mut Context<Self>) -> impl Future<Output = ()> + use<> {
        let executor = cx.background_executor().clone();
        let mcp = self.mcp_live.stop();
        self.dialog = None;
        self.prompt_task.take();
        self.prompts.clear();
        let mut terminal_cleanup = Vec::new();
        for connection in self.connections.values() {
            if let Connection::Connected { panes, .. } = connection {
                for terminal in &panes.terminals {
                    if let Some(task) = terminal.update(cx, |terminal, cx| terminal.stop(cx)) {
                        terminal_cleanup.push(task);
                    }
                }
            }
        }
        self.connections.clear();
        let client = self.client.clone();
        let index = self.edits.shutdown();
        async move {
            mcp.await;
            for cleanup in terminal_cleanup {
                cleanup.await;
            }
            if let Some(client) = client {
                client.shutdown().await;
            }
            if let Some(index) = index {
                let mut index = index.await;
                executor
                    .spawn(async move {
                        if let Err(error) = index.cleanup_synced() {
                            eprintln!("Vela: couldn't clean the edit cache: {error}");
                        }
                    })
                    .await;
            }
        }
    }

    pub fn request_quit(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.quitting {
            return;
        }
        self.quitting = true;
        crate::pane::finder::begin_quit(cx);
        let shutdown = self.shutdown(cx);
        cx.notify();
        cx.spawn_in(window, async move |_, cx| {
            shutdown.await;
            let _ = cx.update(|_, cx| {
                crate::pane::finder::quit_cleanup(cx)();
                cx.quit();
            });
        })
        .detach();
    }

    fn updater_config(&self) -> vela_core::updater::Config {
        let mut config = vela_core::updater::Config {
            include_prereleases: self.settings.include_prereleases,
            ..Default::default()
        };
        if let Some(url) = dev::update_base_url().filter(|url| !url.is_empty()) {
            config.base_url = Some(url);
        }
        if let Some(pubkey) = dev::update_pubkey().filter(|key| !key.is_empty()) {
            config.pubkey = pubkey;
        }
        if let Some(version) = dev::update_version().filter(|ver| !ver.is_empty()) {
            config.current_version = version;
        }
        config
    }

    pub fn check_for_updates(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !matches!(self.update_state, UpdateState::Idle) {
            return;
        }
        self.recheck_for_updates(window, cx);
    }

    pub(super) fn recheck_for_updates(&mut self, window: &Window, cx: &mut Context<Self>) {
        if matches!(self.update_state, UpdateState::Installing { .. }) {
            return;
        }
        self.update_check = None;
        self.set_update_state(UpdateState::Checking);
        cx.notify();
        let config = self.updater_config();
        let task = cx
            .background_executor()
            .spawn(async move { vela_core::updater::check(&config) });
        self.update_check = Some(cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if !matches!(this.update_state, UpdateState::Checking) {
                    return;
                }
                match result {
                    Ok(vela_core::updater::CheckOutcome::UpdateAvailable(release)) => {
                        dev::log(format_args!("update available: v{}", release.version));
                        this.set_update_state(UpdateState::Available {
                            release: *release,
                            error: None,
                        });
                    }
                    Ok(vela_core::updater::CheckOutcome::UpToDate) => {
                        dev::log("update: Vela is up to date");
                        this.set_update_state(UpdateState::Idle);
                    }
                    Err(err) => {
                        dev::log(format_args!("update: {err}"));
                        this.set_update_state(UpdateState::Idle);
                    }
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn set_update_state(&mut self, state: UpdateState) {
        self.update_tooltip = sidebar::format_update_tooltip(&state);
        self.update_state = state;
    }

    fn set_update_progress(&mut self, value: f32, cx: &mut Context<Self>) {
        if let UpdateState::Installing { progress, .. } = &mut self.update_state {
            *progress = value.clamp(0., 1.);
            self.update_tooltip = sidebar::format_update_tooltip(&self.update_state);
            cx.notify();
        }
    }

    pub fn confirm_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog.is_none()
            && !self.saving
            && matches!(self.update_state, UpdateState::Available { .. })
        {
            self.open_dialog(Dialog::Update, window, cx);
        }
    }

    fn install_update(&mut self, window: &Window, cx: &mut Context<Self>) {
        let release = match &self.update_state {
            UpdateState::Available { release, .. } => release.clone(),
            _ => return,
        };
        let target = match vela_core::updater::InstallTarget::detect_current() {
            Ok(target) => target,
            Err(err) => {
                self.set_update_state(UpdateState::Available {
                    release,
                    error: Some(err.to_string()),
                });
                cx.notify();
                return;
            }
        };
        self.set_update_state(UpdateState::Installing {
            release: release.clone(),
            progress: 0.03,
        });
        cx.notify();
        let config = self.updater_config();
        let include_prereleases = config.include_prereleases;
        let (run, handle) = vela_core::updater::prepare_install(config, release.clone(), target);
        cx.background_executor()
            .spawn(async move { run() })
            .detach();
        cx.spawn_in(window, async move |this, cx| {
            while let Some(event) = handle.next().await {
                match event {
                    vela_core::updater::InstallEvent::Progress(progress) => {
                        let _ = this.update(cx, |this, cx| {
                            this.set_update_progress(progress.fraction, cx);
                        });
                    }
                    vela_core::updater::InstallEvent::Finished(Ok(outcome)) => {
                        let _ = this.update(cx, |this, cx| {
                            this.set_update_progress(1., cx);
                        });
                        cx.background_executor()
                            .timer(Duration::from_millis(120))
                            .await;
                        let _ = this.update_in(cx, |this, window, cx| {
                            this.request_restart(outcome.relaunch, window, cx);
                        });
                        return;
                    }
                    vela_core::updater::InstallEvent::Finished(Err(err)) => {
                        dev::log(format_args!("update: {err}"));
                        let message = err.to_string();
                        let _ = this.update_in(cx, |this, window, cx| {
                            if this.settings.include_prereleases != include_prereleases {
                                this.set_update_state(UpdateState::Idle);
                                this.recheck_for_updates(window, cx);
                                return;
                            }
                            this.set_update_state(UpdateState::Available {
                                release: release.clone(),
                                error: Some(message),
                            });
                            cx.notify();
                        });
                        return;
                    }
                }
            }
        })
        .detach();
    }

    pub fn request_restart(
        &mut self,
        relaunch: vela_core::updater::RelaunchTarget,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.quitting {
            return;
        }
        self.quitting = true;
        crate::pane::finder::begin_quit(cx);
        let shutdown = self.shutdown(cx);
        cx.notify();
        cx.spawn_in(window, async move |_, cx| {
            shutdown.await;
            let _ = cx.update(|_, cx| {
                crate::pane::finder::quit_cleanup(cx)();
                if let Err(err) = vela_core::updater::relaunch(&relaunch) {
                    eprintln!("Vela: couldn't restart after updating: {err}");
                }
                cx.quit();
            });
        })
        .detach();
    }

    pub fn select(&mut self, id: &str) {
        if self.selected.as_deref() != Some(id) {
            self.show_stderr = false;
            self.edits.popover = false;
        }
        self.selected = Some(id.to_owned());
        self.row_menu = None;
    }

    /// The root focus, which a drag takes so that Escape reaches the workspace
    /// even though the dragged row leaves the tree.
    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub fn sidebar_visible(&self) -> bool {
        self.sidebar_visible.get()
    }

    /// The card that is gliding into its slot after a drag, with its starting y.
    pub fn settling(&self) -> Option<(&String, f32)> {
        self.settle
            .as_ref()
            .filter(|(_, _, since)| since.elapsed() < Duration::from_secs(1))
            .map(|(id, y, _)| (id, *y))
    }

    /// Opens the floating menu of a server row at `position`.
    pub fn open_row_menu(
        &mut self,
        id: &str,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialog.is_some() || self.reorder.is_some() {
            return;
        }
        let first = cx.focus_handle().tab_stop(true);
        first.focus(window, cx);
        self.row_menu = Some(RowMenu {
            id: id.to_owned(),
            position,
            scope: cx.focus_handle(),
            first,
            last: cx.focus_handle().tab_stop(true),
        });
        cx.notify();
    }

    pub fn dismiss_row_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.row_menu.take().is_some() {
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    pub fn row_menu_action(
        &mut self,
        action: RowAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.row_menu.take() else {
            return;
        };
        let id = menu.id;
        self.focus.focus(window, cx);
        match action {
            RowAction::Session => {
                if matches!(
                    self.connections.get(&id),
                    Some(Connection::Connected { .. })
                ) {
                    self.disconnect(&id, window, cx);
                } else {
                    self.connect(&id, window, cx);
                }
            }
            RowAction::Pin => self.toggle_pin(&id, cx),
            RowAction::Edit => self.open_form(Some(&id), window, cx),
            RowAction::Mcp => self.open_mcp_server(id, window, cx),
            RowAction::Duplicate => self.open_duplicate_form(&id, window, cx),
            RowAction::Delete => self.open_delete(id, window, cx),
        }
        cx.notify();
    }

    /// Starts moving a card. `grab_offset_y` is the cursor y within the card.
    pub fn begin_reorder(&mut self, id: &str, grab_offset_y: f32, cx: &mut Context<Self>) {
        let (pinned, unpinned) = sidebar::split(&self.servers);
        let Some(y) = sidebar::layout(&pinned, &unpinned, None).row_y(id) else {
            return;
        };
        let is_pinned = pinned.contains(&id);
        let group = if is_pinned { &pinned } else { &unpinned };
        let index = group.iter().position(|other| *other == id).unwrap_or(0);
        self.row_menu = None;
        self.settle = None;
        self.reorder = Some(ServerReorder {
            id: id.to_owned(),
            grab_offset_y,
            pointer_y: y + grab_offset_y,
            target: sidebar::Target {
                pinned: is_pinned,
                index,
            },
            held: false,
        });
        cx.notify();
    }

    /// Follows the cursor, `pointer_y` being its y within the list content.
    pub fn reorder_move(&mut self, pointer_y: f32, cx: &mut Context<Self>) {
        let Some(reorder) = &mut self.reorder else {
            return;
        };
        let previous = reorder.target;
        let mut counts = [0, 0];
        let mut grouped = false;
        for server in &self.servers {
            grouped |= server.pinned;
            if server.id != reorder.id {
                counts[usize::from(!server.pinned)] += 1;
            }
        }
        let centre = pointer_y - reorder.grab_offset_y + sidebar::ROW_H / 2.;
        // Moving to another group changes the layout the card is measured against,
        // so repeat until the slot agrees with the layout it produces.
        for _ in 0..3 {
            let target = sidebar::target_for(
                counts[0],
                counts[1],
                grouped,
                reorder.target,
                pointer_y,
                centre,
            );
            if target == reorder.target {
                break;
            }
            reorder.target = target;
        }
        if (pointer_y - reorder.pointer_y).abs() >= 0.25 || reorder.target != previous {
            reorder.pointer_y = pointer_y;
            cx.notify();
        }
    }

    /// Releases the card over the list: it moves to its target and is saved.
    pub fn drop_reorder(&mut self, cx: &mut Context<Self>) {
        self.finish_reorder(true, cx);
    }

    /// Ends the drag. Either way the card glides from where it was let go to its slot.
    fn finish_reorder(&mut self, drop: bool, cx: &mut Context<Self>) {
        let Some(reorder) = self.reorder.take() else {
            return;
        };
        let (pinned, unpinned) = sidebar::split(&self.servers);
        let height = sidebar::layout(
            &pinned,
            &unpinned,
            Some((reorder.id.as_str(), reorder.target)),
        )
        .height;
        let from = sidebar::card_top(&reorder, height);
        self.settle = Some((reorder.id.clone(), from, Instant::now()));
        if drop {
            let group = if reorder.target.pinned {
                pinned
            } else {
                unpinned
            };
            let before = group
                .into_iter()
                .filter(|id| *id != reorder.id)
                .nth(reorder.target.index)
                .map(str::to_owned);
            self.drop_server(&reorder.id, reorder.target.pinned, before.as_deref(), cx);
        }
        cx.notify();
    }

    /// Development hook: shows a card dragged `dy` px from its slot and holds it.
    fn hold_reorder(&mut self, id: &str, dy: f32, cx: &mut Context<Self>) {
        self.begin_reorder(id, sidebar::ROW_H / 2., cx);
        if let Some(reorder) = &mut self.reorder {
            reorder.held = true;
            let pointer = reorder.pointer_y + dy;
            self.reorder_move(pointer, cx);
        }
    }

    pub(crate) fn spec_for(&self, server: &Server) -> ConnectionSpec {
        let detected = (!self.agent_socket.is_empty()).then(|| Path::new(&self.agent_socket));
        spec_with_socket(server, self.settings.agent_socket.as_deref(), detected)
    }

    pub(crate) fn effective_socket(&self) -> Option<&Path> {
        self.settings
            .agent_socket
            .as_deref()
            .or_else(|| (!self.agent_socket.is_empty()).then(|| Path::new(&self.agent_socket)))
    }

    fn migrate_default_socket(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(default) = self.effective_socket().map(Path::to_owned) else {
            return;
        };
        let Some(dir) = self.dir.clone() else { return };
        let mut servers = std::mem::take(&mut self.servers);
        if !config::clear_default_sockets(&mut servers, &default) {
            self.servers = servers;
            return;
        }
        let to_save = servers.clone();
        self.servers = servers;
        let save = cx
            .background_executor()
            .spawn(async move { config::save(&dir, to_save) });
        cx.spawn_in(window, async move |_, _| {
            if let Err(error) = save.await {
                dev::log(format_args!("couldn't migrate servers.toml: {error}"));
            }
        })
        .detach();
    }

    pub(crate) fn choose_left(
        &mut self,
        owner: &str,
        source: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selected.as_deref() != Some(owner)
            || self.saving
            || self.quitting
            || !matches!(
                self.connections.get(owner),
                Some(Connection::Connected { .. })
            )
        {
            return;
        }
        match source {
            Some(id) if id != owner && self.servers.iter().any(|server| server.id == id) => {
                if matches!(self.connections.get(&id), Some(Connection::Disconnecting)) {
                    return;
                }
                self.left_sources.insert(owner.to_owned(), id.clone());
                self.connect(&id, window, cx);
                if !matches!(
                    self.connections.get(&id),
                    Some(Connection::Connecting { .. } | Connection::Connected { .. })
                ) {
                    self.left_sources.remove(owner);
                }
            }
            Some(_) => return,
            None => {
                self.left_sources.remove(owner);
            }
        }
        self.sync_left(owner, window, cx);
    }

    fn sync_left(&mut self, owner: &str, window: &mut Window, cx: &mut Context<Self>) {
        let choice = self.left_sources.get(owner);
        let waiting = choice.is_some_and(|id| {
            matches!(
                self.connections.get(id),
                Some(Connection::Connecting { .. })
            )
        });
        let source = choice.and_then(|id| {
            let server = self.servers.iter().find(|server| server.id == *id)?;
            let Connection::Connected { session, panes } = self.connections.get(id)? else {
                return None;
            };
            Some((
                server.clone(),
                session.clone(),
                panes.initial_remote_path().to_owned(),
            ))
        });
        let server = source.as_ref().map(|(server, ..)| server.clone());
        if let Some(Connection::Connected { panes, .. }) = self.connections.get_mut(owner) {
            let pane = panes.set_left(
                source.map(|(server, session, path)| {
                    (
                        server.id.clone(),
                        server.display_name().to_owned(),
                        session,
                        path,
                    )
                }),
                waiting,
                window,
                cx,
            );
            if let (Some(pane), Some(server)) = (pane, server) {
                Self::wire_remote_pane(&pane, &server, window, cx);
            }
        }
        cx.notify();
    }

    fn update_left_dependents(
        &mut self,
        id: &str,
        connected: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let owners: Vec<_> = self
            .left_sources
            .iter()
            .filter(|(_, source)| source.as_str() == id)
            .map(|(owner, _)| owner.clone())
            .collect();
        for owner in owners {
            if !connected {
                self.left_sources.remove(&owner);
            }
            self.sync_left(&owner, window, cx);
        }
    }

    pub fn connect(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.close_settings(window, cx);
        if self.saving
            || self.quitting
            || matches!(
                self.connections.get(id),
                Some(
                    Connection::Connecting { .. }
                        | Connection::Connected { .. }
                        | Connection::Disconnecting
                )
            )
        {
            return;
        }
        let Some(server) = self.servers.iter().find(|server| server.id == id).cloned() else {
            return;
        };
        let Some(client) = self.client.clone() else {
            return;
        };
        self.connect_attempts += 1;
        let attempt = self.connect_attempts;
        let cancel = ConnectCancel::new();
        self.connections.insert(
            id.into(),
            Connection::Connecting {
                attempt,
                cancel: cancel.clone(),
                can_cancel: false,
            },
        );
        self.show_stderr = false;
        cx.notify();
        let mut spec = self.spec_for(&server);
        dev::isolate_known_hosts(&mut spec);
        let destination = spec.destination();
        let executor = cx.background_executor().clone();
        let timer_id = server.id.clone();
        let timer = cx.background_executor().timer(CONNECT_CANCEL_DELAY);
        cx.spawn_in(window, async move |this, cx| {
            timer.await;
            let _ = this.update_in(cx, |this, _, cx| {
                if let Some(Connection::Connecting {
                    attempt: current,
                    can_cancel,
                    ..
                }) = this.connections.get_mut(&timer_id)
                    && *current == attempt
                {
                    *can_cancel = true;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            if let Some(socket) = redetect_socket(&mut spec, &executor).await {
                let _ = this.update(cx, |this, _| {
                    this.agent_socket = socket.to_string_lossy().into_owned();
                });
            }
            let result = async {
                let session = client.connect_with_cancel(spec, cancel.clone()).await?;
                dev::log(format_args!("connected {}", server.display_name()));
                if cancel.is_cancelled() {
                    let _ = session.disconnect().await;
                    return Err(Error::Cancelled);
                }
                let path = match server.initial_remote_path.clone() {
                    Some(path) if vela_core::path::is_remote_absolute(&path) => Ok(path),
                    Some(path) => session.home_dir().await.map(|home| home.join(path)),
                    None => session.home_dir().await,
                };
                match path {
                    Ok(path) => Ok((session, path)),
                    Err(error) => {
                        let _ = session.disconnect().await;
                        Err(error)
                    }
                }
            }.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let stale = match this.connections.get(&server.id) {
                    Some(Connection::Connecting { attempt: current, .. }) => *current != attempt,
                    _ => true,
                };
                if cancel.is_cancelled() || stale {
                    if let Ok((session, _)) = &result {
                        let session = session.clone();
                        cx.spawn_in(window, async move |_, _| {
                            let _ = session.disconnect().await;
                        })
                        .detach();
                    }
                    return;
                }
                this.clear_password_attempts(server.display_name());
                this.clear_password_attempts(&destination);
                if matches!(&this.dialog, Some(Dialog::Prompt(prompt)) if !prompt.request.is_pending()) {
                    this.finish_dialog(window, cx);
                }
                let state = match result {
                    Ok((session, path)) => this.connected(&server, session, path, window, cx),
                    Err(error) => {
                        dev::log(format_args!("connection failed for {}", server.display_name()));
                        Connection::Error(error)
                    }
                };
                let connected = if let Connection::Connected { session, .. } = &state {
                    Some(session.clone())
                } else {
                    None
                };
                this.connections.insert(server.id.clone(), state);
                this.update_left_dependents(&server.id, connected.is_some(), window, cx);
                if let Some(session) = connected {
                    this.sync_left(&server.id, window, cx);
                    if dev::autoconnect().as_deref() == Some(server.display_name())
                        && let Some(name) = dev::left_source()
                        && let Some(left) = this.servers.iter().find(|left| left.id != server.id && left.display_name() == name)
                    {
                        this.choose_left(&server.id, Some(left.id.clone()), window, cx);
                    }
                    this.edits_connected(&server, window, cx);
                    let id = server.id.clone();
                    cx.spawn_in(window, async move |this, cx| {
                        session.closed().await;
                        let _ = this.update_in(cx, |this, window, cx| {
                            if matches!(this.connections.get(&id), Some(Connection::Connected { session: current, .. }) if current.same_connection(&session)) {
                                this.connections.insert(id.clone(), Connection::Error(std::io::Error::new(
                                    std::io::ErrorKind::BrokenPipe, "SSH connection closed").into()));
                                this.update_left_dependents(&id, false, window, cx);
                                cx.notify();
                            }
                        });
                    }).detach();
                }
                cx.notify();
            });
        }).detach();
    }

    /// Stops an in-flight connection without reporting an error. The core owns
    /// the SSH processes, so cancelling its handle reaps them as well.
    pub fn cancel_connect(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Connection::Connecting { cancel, .. }) = self.connections.remove(id) else {
            return;
        };
        cancel.cancel();
        self.update_left_dependents(id, false, window, cx);
        let Some(server) = self.servers.iter().find(|server| server.id == id) else {
            cx.notify();
            return;
        };
        let display_name = server.display_name().to_owned();
        let destination = self.spec_for(server).destination();
        self.clear_password_attempts(&display_name);
        self.clear_password_attempts(&destination);
        self.prompts
            .retain(|request| request.destination != destination);
        let prompt_matches = matches!(&self.dialog, Some(Dialog::Prompt(prompt)) if prompt.request.destination == destination);
        if prompt_matches {
            self.finish_dialog(window, cx);
        }
        cx.notify();
    }

    fn connected(
        &mut self,
        server: &Server,
        session: Session,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Connection {
        let id = &server.id;
        let memory = self.pane_memory.entry(id.to_owned()).or_default().clone();
        let workspace = cx.weak_entity();
        let picker = cx.new(|cx| LeftPicker::new(workspace, id.clone(), self, cx));
        let mut panes = Panes::new(
            session.clone(),
            picker,
            path,
            memory,
            self.sidebar_visible.clone(),
            window,
            cx,
        );
        panes.remote().update(cx, |pane, _| {
            pane.set_server_name(server.display_name().to_owned())
        });
        Self::wire_remote_pane(panes.remote(), server, window, cx);
        if dev::terminal_view() {
            panes.view = SessionView::Terminal;
            for _ in 0..dev::terminal_tabs() {
                let terminal = Self::add_terminal(&mut panes, id, window, cx);
                let command = vela_core::terminal_start_command(
                    &panes.remote().read(cx).directory().to_string_lossy(),
                );
                terminal.update(cx, |terminal, cx| {
                    terminal.start(session.terminal_command(&command), window, cx)
                });
            }
        }
        cx.subscribe_in(
            panes.local(),
            window,
            move |this, pane, event: &crate::pane::OpenLocalFile, window, cx| {
                let path = event.0.clone();
                let editor = this.settings.editor.clone();
                let pane = pane.downgrade();
                let open = cx
                    .background_executor()
                    .spawn(async move { dev::open_file(&path, editor.as_deref()) });
                cx.spawn_in(window, async move |_, cx| {
                    if let Err(error) = open.await {
                        let _ =
                            pane.update(cx, |pane, cx| pane.report_error(error.to_string(), cx));
                    }
                })
                .detach();
            },
        )
        .detach();
        if self.selected.as_deref() == Some(id) && self.dialog.is_none() {
            panes.focus(window, cx);
        }
        Connection::Connected {
            session,
            panes: Box::new(panes),
        }
    }

    fn wire_remote_pane(
        pane: &Entity<Pane>,
        server: &Server,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let run_server = server.id.clone();
        cx.subscribe_in(
            pane,
            window,
            move |this, _, run: &crate::pane::RunRemote, window, cx| {
                if this.selected.as_deref() != Some(&run_server) {
                    this.select_session(&run_server, window, cx);
                }
                this.run_remote(&run_server, run, window, cx);
            },
        )
        .detach();
        let edit_server = server.clone();
        cx.subscribe_in(
            pane,
            window,
            move |this, _, event: &crate::pane::EditFile, window, cx| {
                this.open_edit(Target::new(&edit_server, event.0.clone()), window, cx);
            },
        )
        .detach();
        let changed_server = server.id.clone();
        cx.subscribe_in(
            pane,
            window,
            move |this, origin, changed: &FilesChanged, window, cx| {
                // The same session can back another view with its own tree and navigation.
                for (id, state) in &this.connections {
                    if let Connection::Connected { panes, .. } = state
                        && let Some(peer) = panes.pane_for_server(id, &changed_server)
                        && peer != origin
                    {
                        peer.update(cx, |pane, cx| pane.refresh_peer(changed, window, cx));
                    }
                }
            },
        )
        .detach();
        let move_server = server.id.clone();
        cx.subscribe_in(
            pane,
            window,
            move |this, pane, event: &crate::pane::MoveFiles, window, cx| {
                let blocked = event.sources.iter().find(|source| {
                    this.edits.rows().iter().any(|row| {
                        row.target.server_id == move_server
                            && row.target.remote_path.starts_with(source)
                    })
                });
                pane.update(cx, |pane, cx| {
                    if let Some(path) = blocked {
                        let name = path
                            .file_name()
                            .unwrap_or(path.as_os_str())
                            .to_string_lossy();
                        pane.report_error(
                            format!("Close any edits for “{name}” before moving it."),
                            cx,
                        );
                    } else {
                        pane.move_files(
                            crate::pane::MoveFiles {
                                sources: event.sources.clone(),
                                folder: event.folder.clone(),
                            },
                            window,
                            cx,
                        );
                    }
                });
            },
        )
        .detach();
    }

    pub fn disconnect(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.connections.get(id), Some(Connection::Connected { .. })) {
            return;
        }
        let Some(Connection::Connected { session, panes }) = self
            .connections
            .insert(id.into(), Connection::Disconnecting)
        else {
            return;
        };
        self.update_left_dependents(id, false, window, cx);
        let terminal_cleanup: Vec<_> = panes
            .terminals
            .iter()
            .filter_map(|terminal| terminal.update(cx, |terminal, cx| terminal.stop(cx)))
            .collect();
        let id = id.to_owned();
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            for cleanup in terminal_cleanup {
                cleanup.await;
            }
            let result = session.disconnect().await;
            let _ = this.update_in(cx, |this, _, cx| {
                match result {
                    Ok(()) => {
                        this.connections.remove(&id);
                    }
                    Err(error) if this.servers.iter().any(|server| server.id == id) => {
                        this.connections.insert(id, Connection::Error(error));
                    }
                    Err(_) => {
                        this.connections.remove(&id);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn open_form(&mut self, id: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        if self.dir.is_none() || self.dialog.is_some() || self.saving {
            return;
        }
        let server = id.and_then(|id| self.servers.iter().find(|server| server.id == id));
        let form = Form::new(server, self.effective_socket(), self.dir.as_deref(), cx);
        self.show_form(form, window, cx);
    }

    /// Prefills the add-server form from a saved server without reusing its id.
    pub fn open_duplicate_form(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.dir.is_none() || self.dialog.is_some() || self.saving {
            return;
        }
        let Some(server) = self.servers.iter().find(|server| server.id == id) else {
            return;
        };
        let form = Form::duplicate(server, self.effective_socket(), self.dir.as_deref(), cx);
        self.show_form(form, window, cx);
    }

    fn show_form(&mut self, mut form: Form, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = dev::form_file() {
            form.pick_file(path);
        }
        if let Some(comment) = dev::form_key() {
            form.preselect(comment);
        }
        if dev::form_password() {
            form.set_agent(false);
        }
        if dev::form_advanced() {
            form.toggle_advanced();
        }
        let socket = form.input(Field::Socket).read(cx).focus_handle(cx);
        self.open_dialog(Dialog::Form(Box::new(form)), window, cx);
        let blur = cx.on_blur(&socket, window, |this, window, cx| {
            if this.editing().is_some_and(|form| form.socket_changed(cx)) {
                this.refresh_keys(window, cx);
            }
        });
        if let Some(form) = self.editing() {
            form.set_blur(blur);
        }
        self.refresh_keys(window, cx);
    }

    /// Asks the agent for its keys without blocking the interface. A newer
    /// request or a closed form makes the answer stale.
    pub fn refresh_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.key_requests += 1;
        let request = self.key_requests;
        let client = self.client.clone();
        let executor = cx.background_executor().clone();
        let Some(form) = self.editing() else { return };
        let Some(socket) = form.begin_listing(request, cx) else {
            return;
        };
        let global = self.settings.agent_socket.clone();
        cx.notify();
        let hint = executor.clone();
        cx.spawn_in(window, async move |this, cx| {
            hint.timer(Duration::from_millis(2100)).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            let path = if socket.is_empty() {
                if global.is_some() {
                    global
                } else {
                    executor
                        .spawn(async { vela_core::bitwarden_agent_sockets().into_iter().next() })
                        .await
                }
            } else {
                Some(PathBuf::from(socket))
            };
            let noted = path
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned());
            let result = match (client, path) {
                (Some(client), Some(path)) => client.list_agent_keys(path).await,
                _ => Err(AgentError::Unavailable),
            };
            let _ = this.update_in(cx, |this, _, cx| {
                let handles = (0..=result.as_ref().map_or(0, Vec::len))
                    .map(|_| cx.focus_handle())
                    .collect();
                if let Some(Dialog::Form(form)) = &mut this.dialog {
                    if let Some(noted) = &noted {
                        form.note_socket(noted);
                    }
                    form.finish_listing(request, result, handles);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Pins or unpins a server, moving it to the edge of the other group.
    pub fn toggle_pin(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(pinned) = self
            .servers
            .iter()
            .find(|server| server.id == id)
            .map(|server| server.pinned)
        else {
            return;
        };
        self.reorder(cx, |servers| config::set_pinned(servers, id, !pinned));
    }

    /// Drops a dragged server into a group, before `before` or at the group's end.
    pub fn drop_server(
        &mut self,
        id: &str,
        pinned: bool,
        before: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        self.reorder(cx, |servers| {
            config::move_server(servers, id, pinned, before);
        });
    }

    fn reorder(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Vec<Server>)) {
        let Some(dir) = self.dir.clone() else { return };
        if self.saving || self.quitting {
            return;
        }
        let previous = self.servers.clone();
        let mut servers = previous.clone();
        change(&mut servers);
        if servers == previous {
            return;
        }
        self.servers = servers.clone();
        self.row_menu = None;
        self.saving = true;
        cx.notify();
        let save = {
            let servers = servers.clone();
            cx.background_executor()
                .spawn(async move { config::save(&dir, servers) })
        };
        cx.spawn(async move |this, cx| {
            let result = save.await;
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                if result.is_ok() {
                    this.config_error = None;
                } else {
                    if this.servers == servers {
                        this.servers = previous;
                    }
                    this.config_error = Some("Couldn't save servers.toml.");
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn open_delete(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog.is_none() && !self.saving {
            self.open_dialog(Dialog::Delete(id), window, cx);
        }
    }

    pub fn editing(&mut self) -> Option<&mut Form> {
        match &mut self.dialog {
            Some(Dialog::Form(form)) if !self.saving => Some(form),
            _ => None,
        }
    }

    pub fn choose_identity(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.editing().is_none() {
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose Public Key".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = paths.await;
            let _ = this.update_in(cx, |this, _, cx| {
                if let Some(form) = this.editing() {
                    match result {
                        Ok(Ok(Some(paths))) => {
                            if let Some(path) = paths.into_iter().next() {
                                form.pick_file(path);
                            }
                        }
                        Ok(Ok(None)) => {}
                        _ => form.message = Some("Couldn't open the file picker."),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn open_dialog(&mut self, dialog: Dialog, window: &mut Window, cx: &mut Context<Self>) {
        self.previous_focus = if self.row_menu.is_some() {
            None
        } else {
            window.focused(cx)
        };
        self.row_menu = None;
        let focus = match &dialog {
            Dialog::Form(form) => Some(form.input(Field::Name)),
            Dialog::Prompt(prompt) => prompt.input.as_ref(),
            Dialog::Delete(_)
            | Dialog::Edit(_)
            | Dialog::DeleteTheme(_)
            | Dialog::EmptyEdits
            | Dialog::Update => None,
        };
        let focus = focus
            .map(|input| input.read(cx).focus_handle(cx))
            .unwrap_or_else(|| self.dialog_focus.clone());
        self.dialog = Some(dialog);
        focus.focus(window, cx);
        cx.notify();
    }

    fn finish_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dialog = None;
        self.previous_focus
            .take()
            .unwrap_or_else(|| self.focus.clone())
            .focus(window, cx);
        self.show_next_prompt(window, cx);
        cx.notify();
    }

    fn clear_password_attempts(&mut self, display_name: &str) {
        self.password_attempts.remove(display_name);
    }

    fn show_next_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog.is_some() || self.mcp.is_open() {
            return;
        }
        while let Some(request) = self.prompts.pop_front() {
            if request.is_pending() {
                let input = match &request.kind {
                    askpass::Kind::HostKeyConfirm { .. } => None,
                    kind => {
                        let (label, secure) = match kind {
                            askpass::Kind::Password => ("Password", true),
                            askpass::Kind::Passphrase => ("Passphrase", true),
                            _ => ("Response", false),
                        };
                        Some(cx.new(|cx| TextInput::new("", label, "", secure, cx)))
                    }
                };
                let rejected = matches!(request.kind, askpass::Kind::Password)
                    && self
                        .password_attempts
                        .get(&request.destination)
                        .is_some_and(|count| *count > 0);
                self.open_dialog(
                    Dialog::Prompt(Prompt {
                        request,
                        input,
                        rejected,
                    }),
                    window,
                    cx,
                );
                return;
            }
        }
    }

    fn cancel_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.saving {
            let password_destination = match &self.dialog {
                Some(Dialog::Prompt(prompt))
                    if matches!(prompt.request.kind, askpass::Kind::Password) =>
                {
                    Some(prompt.request.destination.clone())
                }
                _ => None,
            };
            if let Some(destination) = password_destination {
                self.clear_password_attempts(&destination);
            }
            self.finish_dialog(window, cx);
        }
    }

    fn confirm_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        match self.dialog.as_mut() {
            Some(Dialog::Prompt(prompt)) => {
                if prompt
                    .input
                    .as_ref()
                    .is_some_and(|input| input.read(cx).is_composing())
                {
                    return;
                }
                let password_destination = match &self.dialog {
                    Some(Dialog::Prompt(prompt))
                        if matches!(prompt.request.kind, askpass::Kind::Password) =>
                    {
                        Some(prompt.request.destination.clone())
                    }
                    _ => None,
                };
                if let Some(Dialog::Prompt(prompt)) = self.dialog.take() {
                    let answer = prompt.input.map_or_else(
                        || "yes".into(),
                        |input| input.update(cx, |input, _| input.take_value()),
                    );
                    if let Some(destination) = password_destination {
                        *self.password_attempts.entry(destination).or_insert(0) += 1;
                    }
                    prompt.request.respond(Some(answer));
                }
                self.finish_dialog(window, cx);
            }
            Some(Dialog::Form(form)) if !form.is_composing(window, cx) => {
                let submission = match form.validated(cx) {
                    Ok(submission) => submission,
                    Err(Errors { fields, key }) => {
                        if let Some((field, _)) = fields.first() {
                            form.reveal_field(*field);
                            form.input(*field)
                                .read(cx)
                                .focus_handle(cx)
                                .focus(window, cx);
                        } else {
                            form.focus_key(window, cx);
                        }
                        form.errors = fields;
                        form.key_error = key;
                        cx.notify();
                        return;
                    }
                };
                let id = form.id.clone();
                self.persist(Some((submission.server, submission.key)), id, window, cx);
            }
            Some(Dialog::Edit(EditDialog::Conflict(..)))
                if !self.confirm_focus.is_focused(window) =>
            {
                self.finish_dialog(window, cx);
            }
            Some(Dialog::Edit(_)) => self.confirm_edit(window, cx),
            Some(Dialog::DeleteTheme(id)) => {
                let id = id.clone();
                self.remove_theme(id, window, cx);
            }
            Some(Dialog::Delete(id)) => {
                let id = id.clone();
                self.persist(None, Some(id), window, cx);
            }
            Some(Dialog::EmptyEdits) => self.empty_edit_copies(window, cx),
            Some(Dialog::Update) => {
                self.finish_dialog(window, cx);
                self.install_update(window, cx);
            }
            _ => {}
        }
    }

    fn persist(
        &mut self,
        server: Option<(Server, Option<AgentKey>)>,
        existing: Option<String>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dir) = self.dir.clone() else { return };
        if let Some(id) = &existing
            && self.edits.has_server(id)
            && !self
                .servers
                .iter()
                .find(|old| &old.id == id)
                .zip(server.as_ref())
                .is_some_and(|(old, (new, _))| {
                    old.host == new.host && old.port == new.port && old.user == new.user
                })
        {
            let message =
                "Close this server's edits before changing its destination or removing it.";
            if let Some(form) = self.editing() {
                form.message = Some(message);
            } else {
                self.config_error = Some(message);
                self.dialog = None;
            }
            cx.notify();
            return;
        }
        let mut servers = self.servers.clone();
        self.saving = true;
        cx.notify();
        let server_input = server;
        let save = cx.background_executor().spawn(async move {
            let mut server = None;
            if let Some((mut new, key)) = server_input {
                new.id = match &existing {
                    Some(id) => id.clone(),
                    None => Server::new_id()?,
                };
                if let (Some(key), Auth::Agent { identity_pub, .. }) = (&key, &mut new.auth) {
                    *identity_pub = agent::store_public_key(&dir, key)?;
                }
                server = Some(new);
            }
            match (&mut server, &existing) {
                // An edited server keeps its place and its pin.
                (Some(new), Some(id)) => match servers.iter_mut().find(|old| &old.id == id) {
                    Some(old) => {
                        new.pinned = old.pinned;
                        *old = new.clone();
                    }
                    None => servers.push(new.clone()),
                },
                (Some(new), None) => servers.push(new.clone()),
                (None, Some(id)) => servers.retain(|old| &old.id != id),
                (None, None) => {}
            }
            config::save(&dir, servers.clone())?;
            Ok::<_, std::io::Error>((servers, server, existing))
        });
        let client = self.client.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = save.await;
            let check = this.update_in(cx, |this, window, cx| {
                this.saving = false;
                match result {
                    Ok((servers, server, existing)) => {
                        if let Some(id) = &existing {
                            let original = this.servers.iter().find(|entry| &entry.id == id);
                            let keep_session =
                                original.zip(server.as_ref()).is_some_and(|(old, new)| {
                                    old.host == new.host
                                        && old.port == new.port
                                        && old.user == new.user
                                        && old.auth == new.auth
                                        && old.initial_remote_path == new.initial_remote_path
                                });
                            if !keep_session {
                                this.disconnect(id, window, cx);
                            }
                            if server.is_none()
                                || matches!(this.connections.get(id), Some(Connection::Error(_)))
                            {
                                this.connections.remove(id);
                            }
                            if server.is_none() {
                                this.update_left_dependents(id, false, window, cx);
                                this.pane_memory.remove(id);
                                this.left_sources.remove(id);
                            }
                            this.warnings.remove(id);
                        }
                        this.config_error = None;
                        this.servers = servers;
                        this.selected = server
                            .as_ref()
                            .or_else(|| this.servers.first())
                            .map(|server| server.id.clone());
                        this.show_stderr = false;
                        this.finish_dialog(window, cx);
                        server.filter(|server| matches!(server.auth, Auth::Agent { .. }))
                    }
                    Err(_) => {
                        let message = "Couldn't save servers.toml.";
                        if let Some(form) = this.editing() {
                            form.message = Some(message);
                        } else {
                            this.config_error = Some(message);
                            this.finish_dialog(window, cx);
                        }
                        cx.notify();
                        None
                    }
                }
            });
            if let (Ok(Some(server)), Some(client)) = (check, client) {
                let Ok(mut spec) = this.update(cx, |this, _| this.spec_for(&server)) else {
                    return;
                };
                if let Some(socket) = redetect_socket(&mut spec, cx.background_executor()).await {
                    let _ = this.update(cx, |this, _| {
                        this.agent_socket = socket.to_string_lossy().into_owned();
                    });
                }
                dev::isolate_known_hosts(&mut spec);
                let warning = identity_warning(&client, spec).await;
                let _ = this.update_in(cx, |this, _, cx| {
                    if let Some(warning) = warning
                        && this.servers.contains(&server)
                    {
                        this.warnings.insert(server.id, warning);
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn render_dialog(&self, theme: Theme, cx: &Context<Self>) -> Option<AnyElement> {
        let dialog = self.dialog.as_ref()?;
        let (title, lead, body, confirm): (gpui::SharedString, modal::Lead, _, _) = match dialog {
            Dialog::Edit(dialog) => return Some(self.edit_dialog(dialog, theme, cx)),
            Dialog::DeleteTheme(id) => {
                let theme_def = cx
                    .global::<Appearance>()
                    .themes
                    .iter()
                    .find(|theme| &theme.id == id)?;
                (
                    "Delete Theme".into(),
                    Some((IconName::Trash, theme.danger)),
                    div().child(format!(
                        "“{}” will be deleted. This action can't be undone.",
                        theme_def.name
                    )),
                    "Delete",
                )
            }
            Dialog::Form(form) => (
                if form.id.is_some() {
                    "Edit Server".into()
                } else {
                    "Add Server".into()
                },
                None,
                form.render(theme, cx),
                "Save",
            ),
            Dialog::Delete(id) => {
                let server = self.servers.iter().find(|server| &server.id == id)?;
                (
                    "Remove Server".into(),
                    Some((IconName::Trash, theme.danger)),
                    div().child(format!(
                        "Remove “{}” from the server list?",
                        server.display_name()
                    )),
                    "Delete",
                )
            }
            Dialog::EmptyEdits => (
                "Clear edit copies?".into(),
                Some((IconName::Trash, theme.danger)),
                div().child(
                    "Uploaded copies will be deleted. Copies with unuploaded changes or open in the editor will be kept.",
                ),
                "Clear",
            ),
            Dialog::Update => {
                let UpdateState::Available { release, .. } = &self.update_state else {
                    return None;
                };
                let preview = release.changelog.as_deref()
                    .map(vela_core::updater::changelog_preview)
                    .unwrap_or_default();
                let body = div().flex().flex_col().gap_2()
                    .child("Vela will restart automatically once the update finishes.")
                    .when(!preview.is_empty(), |body| body.child(
                        div().debug_selector(|| "update-changelog".into())
                            .flex().flex_col().gap_1().rounded(px(6.)).bg(theme.panel).p_2()
                            .text_size(px(12.)).text_color(theme.secondary_text)
                            .children(preview.into_iter().map(|line| div().child(line)))
                    ));
                let (title, action) = if release.is_downgrade {
                    (format!("Return to stable Vela v{}?", release.version), "Return to Stable")
                } else {
                    (format!("Update to Vela v{}?", release.version), "Update")
                };
                (
                    title.into(),
                    Some((IconName::CircleArrowDown, theme.accent)),
                    body,
                    action,
                )
            }
            Dialog::Prompt(prompt) => {
                let destination = &prompt.request.destination;
                let body = div().flex().flex_col().gap_2().child(
                    div()
                        .text_color(theme.secondary_text)
                        .child(destination.clone()),
                );
                match &prompt.request.kind {
                    askpass::Kind::HostKeyConfirm { fingerprint } => (
                        "Unknown Server Key".into(),
                        Some((IconName::Key, theme.accent)),
                        body.child("This is your first connection to this server. Verify the fingerprint before trusting its key.")
                            .child(technical_text(fingerprint.clone(), theme)),
                        "Trust and Connect",
                    ),
                    kind => {
                        let (kind_name, label) = match kind {
                            askpass::Kind::Password => ("Server Password", "Password"),
                            askpass::Kind::Passphrase => ("Key Passphrase", "Passphrase"),
                            _ => ("Authentication Request", prompt.request.prompt.as_str()),
                        };
                        (
                            format!("{kind_name} · {destination}").into(),
                            Some((IconName::Lock, theme.secondary_text)),
                            div()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(label.to_owned())
                                .children(prompt.input.clone())
                                .when(
                                    matches!(kind, askpass::Kind::Password) && prompt.rejected,
                                    |body| {
                                        body.child(crate::form::error_text(
                                            "The server rejected the password.",
                                            theme,
                                        ))
                                    },
                                ),
                            "Connect",
                        )
                    }
                }
            }
        };
        let footer = div()
            .flex()
            .flex_none()
            .justify_end()
            .gap_2()
            .child(
                button(
                    "cancel",
                    "Cancel",
                    Variant::Secondary,
                    theme,
                    cx.listener(|this, _, window, cx| this.cancel_dialog(window, cx)),
                )
                .debug_selector(|| "dialog-cancel".into()),
            )
            .child({
                let label = if self.saving { "Saving…" } else { confirm };
                let on_click = cx.listener(|this, _, window, cx| this.confirm_dialog(window, cx));
                if label == "Connect" {
                    icon_text_button(
                        "confirm",
                        IconName::Plug,
                        label,
                        Variant::Primary,
                        None,
                        theme,
                        on_click,
                    )
                } else if matches!(dialog, Dialog::DeleteTheme(_) | Dialog::EmptyEdits) {
                    let mut danger = theme;
                    danger.primary = theme.danger;
                    danger.primary_hover = theme.danger;
                    button("confirm", label, Variant::Primary, danger, on_click)
                } else {
                    button("confirm", label, Variant::Primary, theme, on_click)
                }
                .track_focus(&self.confirm_focus)
                .debug_selector(|| "dialog-confirm".into())
            });
        Some(
            modal::overlay(
                title,
                lead,
                body.into_any_element(),
                footer.into_any_element(),
                &self.dialog_focus,
                &self.confirm_focus,
                theme,
                matches!(dialog, Dialog::Update),
                cx,
            )
            .into_any_element(),
        )
    }

    fn sidebar_button(&self, theme: Theme, cx: &Context<Self>) -> gpui::Stateful<gpui::Div> {
        icon_button(
            "toggle-sidebar",
            if self.sidebar_visible.get() {
                "Hide Sidebar"
            } else {
                "Show Sidebar"
            },
            IconName::Sidebar,
            true,
            theme,
        )
        .tooltip(crate::context_menu::tooltip(format!(
            "{} · {}",
            if self.sidebar_visible.get() {
                "Hide Sidebar"
            } else {
                "Show Sidebar"
            },
            crate::keybindings::shortcut("⌘S", "Ctrl+S")
        )))
        .aria_keyshortcuts(crate::keybindings::shortcut("Meta+S", "Control+S"))
        .on_click(cx.listener(|this, _, window, cx| this.toggle_sidebar(window, cx)))
    }

    fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_visible.set(!self.sidebar_visible.get());
        self.row_menu = None;
        window.refresh();
        cx.notify();
    }

    fn content(
        &self,
        theme: Theme,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        if let Some(server) = self
            .servers
            .iter()
            .find(|server| Some(&server.id) == self.selected.as_ref())
            && let Some(Connection::Connected { panes, .. }) = self.connections.get(&server.id)
        {
            let id = server.id.clone();
            let terminal_label = (panes.view == SessionView::Terminal)
                .then(|| external_terminal::action_label("Open", ExternalTerminals::selected(cx)));
            let mcp_status = self.mcp_header_status(&id);
            let (agents_button, agents_width) = self.mcp_agent_header(theme, window, cx).unzip();
            let edit_count = self.edit_header_count(&id);
            let button_width =
                |label: &str| HEADER_BUTTON_CHROME + header_text_width(window, label, 13.);
            let edits_badge_width = if edit_count > 0 {
                px(8. + 6.) + header_text_width(window, &edit_count.to_string(), 12.)
            } else {
                px(0.)
            };
            let sidebar_width = if self.sidebar_visible.get() {
                px(sidebar::WIDTH)
            } else {
                px(0.)
            };
            let show_new_terminal =
                panes.view == SessionView::Terminal && panes.terminals.len() == 1;
            let layout = SessionHeaderLayout::new(
                window.viewport_size().width - sidebar_width,
                session_identity_width(window),
                agents_width,
                mcp_status.is_visible().then(|| {
                    header_text_width(window, &mcp_status.button_label(), 13.).min(MCP_LABEL_MAX)
                }),
                button_width("Edits") + edits_badge_width,
                (
                    terminal_label.as_deref().map(button_width),
                    show_new_terminal,
                ),
                button_width("Disconnect"),
            );
            let mcp_header = self.mcp_action_group(
                &id,
                agents_button,
                &mcp_status,
                layout.mcp_label_max,
                theme,
                cx,
            );
            let tab_strip = self.terminal_strip(&id, theme, cx);
            return panes.render(
                cx,
                server,
                (
                    self.sidebar_button(theme, cx),
                    session_switch(panes.view, theme, {
                        let workspace = cx.weak_entity();
                        move |view, window, cx| {
                            let _ = workspace
                                .update(cx, |this, cx| this.switch_session_view(view, window, cx));
                        }
                    }),
                    terminal_label.map(|label| {
                        div()
                            .flex()
                            .gap_1()
                            .when(show_new_terminal, |group| {
                                group.child(
                                    crate::components::button::icon_button(
                                        "new-terminal",
                                        "New Terminal",
                                        IconName::Plus,
                                        crate::components::button::Variant::Secondary,
                                        theme,
                                        cx.listener(|this, _, window, cx| {
                                            this.new_terminal(window, cx)
                                        }),
                                    )
                                    .tooltip(crate::context_menu::tooltip(format!(
                                        "New Terminal · {}",
                                        crate::keybindings::shortcut("⌘T", "Ctrl+⇧T")
                                    )))
                                    .h(px(26.))
                                    .w(px(26.))
                                    .px_0(),
                                )
                            })
                            .child(session_action_button(
                                "open-external-terminal",
                                IconName::ExternalLink,
                                label,
                                layout.terminal_icon_only,
                                theme,
                                cx.listener(|this, _, window, cx| {
                                    this.open_in_external_terminal(window, cx)
                                }),
                            ))
                            .into_any_element()
                    }),
                    layout,
                    tab_strip,
                ),
                theme,
                (mcp_header, self.edit_header(edit_count, theme, cx)),
                self.edit_status(&id, theme, cx),
                cx.listener(move |this, _, window, cx| this.disconnect(&id, window, cx)),
            );
        }
        let mut panel = div()
            .id("main")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .bg(if theme.glassy {
                theme.chrome(theme.background)
            } else {
                theme.panel
            })
            .p_6()
            .when(!self.sidebar_visible.get(), |panel| {
                panel.child(self.sidebar_button(theme, cx))
            });
        if let Some(error) = self.config_error {
            panel = panel.child(
                div()
                    .p_3()
                    .rounded(px(8.))
                    .bg(theme.danger_bg)
                    .text_color(theme.danger)
                    .child(error),
            );
        }
        let Some(server) = self
            .servers
            .iter()
            .find(|server| Some(&server.id) == self.selected.as_ref())
        else {
            let hint = if self.loading {
                "Loading servers…"
            } else {
                "Connect to a server to get started"
            };
            return panel
                .children(
                    self.mcp_agent_header(theme, window, cx)
                        .map(|(button, _)| button),
                )
                .when(self.config_error.is_none(), |panel| {
                    panel.child(
                        div()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(theme.secondary_text)
                            .child(hint),
                    )
                });
        };
        let id = &server.id;
        let header = div()
            .w_full()
            .flex()
            .items_start()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .text_size(px(18.))
                            .font_weight(FontWeight::MEDIUM)
                            .truncate()
                            .child(server.display_name().to_owned()),
                    )
                    .child(
                        div()
                            .text_color(theme.secondary_text)
                            .truncate()
                            .child(format!("{}@{}", server.user, server.host)),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        self.mcp_action_group(
                            id,
                            self.mcp_agent_header(theme, window, cx)
                                .map(|(button, _)| button),
                            &self.mcp_header_status(id),
                            MCP_LABEL_MAX,
                            theme,
                            cx,
                        ),
                    )
                    .child(self.edit_header(self.edit_header_count(id), theme, cx)),
            );
        let mut details = div()
            .mt_2()
            .flex()
            .flex_col()
            .gap_3()
            .items_start()
            .child(header);
        if let Some(warning) = self.warnings.get(id) {
            details = details.child(motion::appear(
                div()
                    .w_full()
                    .p_3()
                    .rounded(px(8.))
                    .bg(theme.warning_bg)
                    .text_color(theme.warning)
                    .child(warning.clone()),
                "ssh-warning",
                -4.,
                motion::FAST,
            ));
        }

        let action = |label: &'static str, cx: &Context<Self>| {
            let id = id.clone();
            let on_click = cx.listener(move |this, _, window, cx| {
                this.connect(&id, window, cx);
            });
            icon_text_button(
                "connect",
                if label == "Retry" {
                    IconName::RotateCcw
                } else {
                    IconName::Plug
                },
                label,
                Variant::Primary,
                None,
                theme,
                on_click,
            )
            .debug_selector(|| "connect".into())
        };
        let details = match self.connections.get(id) {
            Some(Connection::Connecting {
                attempt,
                can_cancel,
                ..
            }) => {
                let mut state = details.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(motion::spin(
                            icon(IconName::Spinner).text_color(theme.secondary_text),
                            ("connecting-spinner", *attempt),
                        ))
                        .child(div().text_color(theme.secondary_text).child("Connecting…")),
                );
                if *can_cancel {
                    let server_id = id.clone();
                    state = state.child(motion::appear(
                        icon_text_button(
                            "cancel-connect",
                            IconName::Close,
                            "Cancel",
                            Variant::Secondary,
                            None,
                            theme,
                            cx.listener(move |this, _, window, cx| {
                                this.cancel_connect(&server_id, window, cx);
                            }),
                        ),
                        ("cancel-connect-appear", *attempt),
                        4.,
                        motion::FAST,
                    ));
                }
                state
            }
            Some(Connection::Disconnecting) => details.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(motion::spin(
                        icon(IconName::Spinner).text_color(theme.secondary_text),
                        "disconnecting-spinner",
                    ))
                    .child(
                        div()
                            .text_color(theme.secondary_text)
                            .child("Disconnecting…"),
                    ),
            ),
            Some(Connection::Connected { .. }) => unreachable!("rendered above"),
            Some(Connection::Error(error)) => {
                let (message, extra, changed, can_edit) = match error {
                    Error::AuthFailed { .. } => ("Authentication failed", None, false, true),
                    Error::HostKeyChanged { .. } => (
                        "The server's key changed. The connection was blocked.",
                        None,
                        true,
                        true,
                    ),
                    Error::HostKeyRejected { .. } => {
                        ("The server's key wasn't accepted.", None, false, true)
                    }
                    Error::Io(_) => (
                        "Couldn't establish or maintain the SSH connection.",
                        None,
                        false,
                        false,
                    ),
                    Error::Sftp(_) => (
                        "Couldn't open the SFTP session or read the remote folder.",
                        None,
                        false,
                        false,
                    ),
                    Error::ConnectFailed { stderr, .. } => (
                        "Couldn't connect to the server.",
                        Some(stderr),
                        false,
                        false,
                    ),
                    Error::SizeLimit(_) => ("The transfer limit was exceeded.", None, false, false),
                    Error::Cancelled => ("The connection was canceled.", None, false, false),
                };
                let mut banner = div()
                    .w_full()
                    .p_3()
                    .rounded(px(8.))
                    .bg(theme.danger_bg)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap_2()
                            .child(
                                icon(IconName::Error)
                                    .size(px(15.))
                                    .mt(px(1.5))
                                    .flex_none()
                                    .text_color(theme.danger),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(theme.danger)
                                    .when(changed, |message| {
                                        message.font_weight(FontWeight::SEMIBOLD)
                                    })
                                    .child(message),
                            ),
                    );
                if let Some(stderr) = extra {
                    let show = self.show_stderr;
                    banner = banner.child(
                        div()
                            .id("stderr")
                            .role(Role::Button)
                            .tab_index(0)
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap_1()
                            .self_start()
                            .px_1()
                            .py(px(2.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(theme.danger_bg)
                            .text_size(px(12.))
                            .text_color(theme.danger)
                            .child(
                                icon(if show {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .size(px(13.))
                                .text_color(theme.danger),
                            )
                            .child(if show {
                                "Hide SSH Details"
                            } else {
                                "Show SSH Details"
                            })
                            .hover(move |style| style.bg(theme.hover))
                            .focus_visible(move |style| style.border_color(theme.accent))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_stderr = !this.show_stderr;
                                cx.notify();
                            })),
                    );
                    if self.show_stderr {
                        banner = banner.child(technical_text(stderr.clone(), theme));
                    }
                }
                let mut actions = div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(action("Retry", cx));
                if can_edit {
                    let edit_id = id.clone();
                    actions = actions.child(
                        icon_text_button(
                            "edit-server",
                            IconName::Pencil,
                            "Edit Server",
                            Variant::Secondary,
                            None,
                            theme,
                            cx.listener(move |this, _, window, cx| {
                                this.open_form(Some(&edit_id), window, cx)
                            }),
                        )
                        .debug_selector(|| "edit-server".into()),
                    );
                }
                details.child(banner).child(actions)
            }
            None if self.client.is_some() => details.child(action("Connect", cx)),
            None => details.child(
                div()
                    .text_color(theme.danger)
                    .child("Couldn't start the SSH client."),
            ),
        };
        panel.child(details.child(self.edit_status(id, theme, cx)))
    }
}

fn technical_text(text: String, theme: Theme) -> gpui::Div {
    div()
        .w_full()
        .min_w_0()
        .p_2()
        .rounded(px(6.))
        .bg(theme.selection)
        .font_family(crate::theme::monospace())
        .text_size(px(12.))
        .child(text)
}

async fn identity_warning(client: &Client, spec: vela_core::ConnectionSpec) -> Option<String> {
    match client.effective_identities(spec.clone()).await {
        Ok(identities) if identities.len() > 1 => {
            let Auth::Agent { identity_pub, .. } = spec.auth else {
                return None;
            };
            let mut skipped_selected = false;
            let extra = identities
                .into_iter()
                .filter(|path| {
                    if !skipped_selected && *path == identity_pub {
                        skipped_selected = true;
                        false
                    } else {
                        true
                    }
                })
                .map(|path| path.to_string_lossy().into_owned())
                .collect::<Vec<_>>();
            Some(format!(
                "Your ~/.ssh/config adds other keys for this host. This may use up the allowed authentication attempts.\n{}",
                extra.join("\n")
            ))
        }
        Ok(_) => None,
        Err(_) => Some("Couldn't check the keys in ~/.ssh/config.".into()),
    }
}

#[cfg(target_os = "macos")]
fn titlebar_height(window: &Window) -> gpui::Pixels {
    if window.is_fullscreen() {
        px(0.)
    } else {
        px(crate::MACOS_TITLEBAR_HEIGHT)
    }
}

/// The status of an `ssh` that exited with code 1, for previews and tests.
fn exit_status_one() -> std::process::ExitStatus {
    #[cfg(unix)]
    {
        std::os::unix::process::ExitStatusExt::from_raw(256)
    }
    #[cfg(windows)]
    {
        std::os::windows::process::ExitStatusExt::from_raw(1)
    }
}

#[cfg(not(target_os = "macos"))]
fn titlebar_height(_: &Window) -> gpui::Pixels {
    px(0.)
}

#[cfg(target_os = "macos")]
fn macos_titlebar(height: gpui::Pixels, theme: Theme) -> gpui::Div {
    div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .h(height)
        .px(px(80.))
        .flex()
        .items_center()
        .justify_center()
        .text_color(theme.secondary_text)
        .font_weight(FontWeight::MEDIUM)
        .child(div().min_w_0().truncate().child("Vela"))
        .on_mouse_down(gpui::MouseButton::Left, |event, window, cx| {
            // The macOS backend handles native controls above this view and
            // leaves drag handling to apps with a transparent title bar.
            if event.click_count == 2 {
                window.titlebar_double_click();
            } else {
                window.start_window_move();
            }
            cx.stop_propagation();
        })
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(started_at) = self.trace_startup.take() {
            window.on_next_frame(move |_, _| {
                eprintln!(
                    "Vela startup: {:.2} ms",
                    started_at.elapsed().as_secs_f64() * 1000.0
                );
            });
        }
        let background = cx.global::<Appearance>().window_background();
        if self.window_background != Some(background) {
            window.set_background_appearance(background);
            self.window_background = Some(background);
        }
        let theme = Theme::current(window, cx);
        if self.reorder.as_ref().is_some_and(|reorder| !reorder.held) && !cx.has_active_drag() {
            // The drag ended without a drop over the list.
            self.finish_reorder(false, cx);
        }
        for (id, connection) in &self.connections {
            if let Connection::Connected { panes, .. } = connection {
                for terminal in &panes.terminals {
                    let visible = !self.quitting
                        && !self.settings_page.is_open()
                        && self.selected.as_ref() == Some(id)
                        && panes.view == SessionView::Terminal
                        && panes.terminal.as_ref() == Some(terminal);
                    terminal.update(cx, |terminal, _| {
                        terminal.set_palette(theme.terminal, self.settings.terminal_colors);
                        terminal.set_selected(visible, window);
                    });
                }
            }
        }
        let settings_open = self.settings_page.is_open();
        let settings_visible = self.settings_page.is_visible();
        let settings_animating = self.settings_page.is_opening() || self.settings_page.is_closing();
        let generation = self.settings_page.transition_generation();
        let transfer_overlay = if !settings_visible && self.dialog.is_none() && !self.edits.popover
        {
            match self
                .selected
                .as_ref()
                .and_then(|id| self.connections.get(id))
            {
                Some(Connection::Connected { panes, .. }) => Some(panes.overlay()),
                _ => None,
            }
        } else {
            None
        };
        let content = if !settings_visible {
            self.content(theme, window, cx).into_any_element()
        } else if settings_open && !settings_animating {
            // A settled page is the only content, so glass never stacks two
            // translucent backgrounds or paints hidden work underneath.
            self.render_settings(theme, window, cx).into_any_element()
        } else {
            let base = self.content(theme, window, cx);
            let base = if theme.glassy && self.settings_page.is_opening() {
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .child(base)
                    .with_animation(
                        ("settings-base-open", generation),
                        Animation::new(motion::BASE).with_easing(ease_out_quint()),
                        |base, t| base.opacity(1. - t),
                    )
                    .into_any_element()
            } else if theme.glassy && self.settings_page.is_closing() {
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .child(base)
                    .with_animation(
                        ("settings-base-close", generation),
                        Animation::new(motion::FAST).with_easing(ease_out_quint()),
                        |base, t| base.opacity(t),
                    )
                    .into_any_element()
            } else {
                base.into_any_element()
            };
            let page = div()
                .relative()
                .flex()
                .flex_1()
                .min_h_0()
                .when(!theme.glassy, |page| page.bg(theme.background))
                .child(self.render_settings(theme, window, cx));
            let panel = if self.settings_page.is_opening() {
                page.occlude()
                    .with_animation(
                        ("settings-open", generation),
                        Animation::new(motion::BASE).with_easing(ease_out_quint()),
                        move |panel, t| panel.opacity(t).top(px(8. * (1. - t))),
                    )
                    .into_any_element()
            } else if self.settings_page.is_closing() {
                page.with_animation(
                    ("settings-close", generation),
                    Animation::new(motion::FAST).with_easing(ease_out_quint()),
                    |panel, t| panel.opacity(1. - t),
                )
                .into_any_element()
            } else {
                page.into_any_element()
            };
            div()
                .relative()
                .flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .child(base)
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .child(panel),
                )
                .into_any_element()
        };
        let titlebar_height = titlebar_height(window);
        // Each column paints its own portion of the strip. The sidebar's
        // background and divider follow its animated width.
        let content = if titlebar_height > px(0.) {
            let connected = self.selected.as_ref().is_some_and(|id| {
                matches!(self.connections.get(id), Some(Connection::Connected { .. }))
            });
            let same_background = theme.glassy && !connected;
            let content_color = if same_background {
                theme.background
            } else {
                theme.panel
            };
            let strip = if !settings_visible {
                div()
                    .h(titlebar_height)
                    .flex_none()
                    .bg(theme.chrome(content_color))
            } else if (settings_open && !settings_animating) || cx.reduce_motion() {
                div()
                    .h(titlebar_height)
                    .flex_none()
                    .bg(theme.chrome(theme.background))
            } else {
                let mut strip = div()
                    .relative()
                    .h(titlebar_height)
                    .flex_none()
                    .bg(theme.chrome(content_color));
                if !same_background {
                    let strip_page = div()
                        .absolute()
                        .inset_0()
                        .bg(theme.chrome(theme.background));
                    let overlay = if self.settings_page.is_opening() {
                        strip_page
                            .with_animation(
                                ("titlebar-settings-open", generation),
                                Animation::new(motion::BASE).with_easing(ease_out_quint()),
                                |overlay, t| overlay.opacity(t),
                            )
                            .into_any_element()
                    } else {
                        strip_page
                            .with_animation(
                                ("titlebar-settings-close", generation),
                                Animation::new(motion::FAST).with_easing(ease_out_quint()),
                                |overlay, t| overlay.opacity(1. - t),
                            )
                            .into_any_element()
                    };
                    strip = strip.child(overlay);
                }
                strip
            };
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .child(strip)
                .child(content)
                .into_any_element()
        } else {
            content
        };
        let root = div()
            .relative()
            .flex()
            .size_full()
            .track_focus(&self.focus)
            .key_context("Workspace")
            .on_action(cx.listener(|this, _: &ShowFiles, window, cx| {
                this.switch_session_view(SessionView::Files, window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &NewTerminal, window, cx| this.new_terminal(window, cx)),
            )
            .on_action(cx.listener(|this, _: &CloseTerminal, window, cx| {
                if this.settings_page.is_open() || this.dialog.is_some() || this.quitting {
                    return;
                }
                if let Some(id) = this.selected.clone()
                    && let Some(Connection::Connected { panes, .. }) = this.connections.get(&id)
                    && panes.view == SessionView::Terminal
                    && let Some(tab) = panes.terminal.clone()
                {
                    this.close_terminal(&id, &tab, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &NextTerminal, window, cx| {
                this.cycle_terminal(true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &PreviousTerminal, window, cx| {
                this.cycle_terminal(false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowTerminal, window, cx| {
                this.switch_session_view(SessionView::Terminal, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebar, window, cx| {
                if this.dialog.is_none() {
                    this.toggle_sidebar(window, cx);
                }
            }))
            .on_action(
                cx.listener(|this, _: &OpenSettings, window, cx| this.open_settings(window, cx)),
            )
            .on_action(cx.listener(|this, _: &Next, window, cx| {
                if !this.theme_editor_tab(false, window, cx) {
                    window.focus_next(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Previous, window, cx| {
                if !this.theme_editor_tab(true, window, cx) {
                    window.focus_prev(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &DismissMenu, window, cx| {
                if this.close_mcp_denial(window, cx) {
                    return;
                }
                if this.reorder.is_some() {
                    cx.stop_active_drag(window);
                    this.finish_reorder(false, cx);
                    return;
                }
                if this.settings_page.is_open() && this.dialog.is_none() && this.row_menu.is_none()
                {
                    if this.close_mcp_settings_popup(window, cx) {
                        return;
                    }
                    if !this.dismiss_theme_editor(window, cx) {
                        this.close_settings(window, cx);
                    }
                    return;
                }
                this.dismiss_row_menu(window, cx);
                this.edits.popover = false;
                this.dismiss_mcp_activity(cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &modal::Confirm, window, cx| {
                if this.mcp.is_open() {
                    this.confirm_mcp(window, cx);
                    return;
                }
                if !matches!(this.dialog, Some(Dialog::Update))
                    || this.confirm_focus.is_focused(window)
                {
                    this.confirm_dialog(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &modal::Cancel, window, cx| {
                if this.mcp.is_open() {
                    this.cancel_mcp(window, cx);
                } else {
                    this.cancel_dialog(window, cx);
                }
            }))
            // Each zone paints its own backdrop in glass mode. A full-window
            // base here would increase the effective opacity under every zone.
            .when(!theme.glassy, |root| root.bg(theme.background))
            .font_family(".SystemUIFont")
            .text_size(px(13.))
            .line_height(px(18.))
            .text_color(theme.text)
            .when(self.quitting, |root| {
                root.child(
                    div()
                        .flex_1()
                        .p_4()
                        .when(titlebar_height > px(0.), |panel| {
                            panel.pt(px(16.) + titlebar_height)
                        })
                        .bg(theme.chrome(theme.background))
                        .child("Closing connections…"),
                )
            })
            .when(!self.quitting, |root| {
                root.child(sidebar::render(self, theme, titlebar_height, cx))
                    .child(content)
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .top(titlebar_height)
                            .children(transfer_overlay)
                            .children(self.edit_popover(theme, titlebar_height, window, cx))
                            .children(self.mcp_live_overlay(theme, window, cx))
                            .children(self.render_dialog(theme, cx))
                            .children(self.render_mcp_dialog(theme, cx))
                            .children(self.row_menu.as_ref().and_then(|menu| {
                                let server =
                                    self.servers.iter().find(|server| server.id == menu.id)?;
                                Some(sidebar::row_menu(
                                    menu,
                                    server,
                                    self.connections.get(&menu.id),
                                    self.mcp_header_status(&menu.id).is_visible(),
                                    theme,
                                    cx,
                                ))
                            })),
                    )
            });
        #[cfg(target_os = "macos")]
        let root = root.when(titlebar_height > px(0.), |root| {
            root.child(macos_titlebar(titlebar_height, theme))
        });
        root
    }
}

fn should_check_updates_on_launch(preview_active: bool) -> bool {
    !preview_active
}

#[cfg(test)]
mod tests {
    use std::fs;

    use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px};

    use super::*;

    #[test]
    fn launch_update_checks_are_disabled_for_previews() {
        assert!(should_check_updates_on_launch(false));
        assert!(!should_check_updates_on_launch(true));
    }

    #[gpui::test]
    fn a_second_password_prompt_for_the_same_destination_is_rejected(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        crate::dev::TEST_CONFIG.with(|config| *config.borrow_mut() = Some(dir.path().to_owned()));
        cx.update(bind_keys);
        let (workspace, cx) =
            cx.add_window_view(|window, cx| Workspace::new(None, None, None, window, cx));
        cx.run_until_parked();
        let fake = || askpass::Request::fake("prueba", "Password:", askpass::Kind::Password);
        workspace.update_in(cx, |this, window, cx| {
            this.prompts.push_back(fake());
            this.show_next_prompt(window, cx);
        });
        workspace.update(cx, |this, _| {
            let Some(Dialog::Prompt(prompt)) = &this.dialog else {
                panic!("no prompt");
            };
            assert!(!prompt.rejected);
        });
        workspace.update_in(cx, |this, window, cx| this.confirm_dialog(window, cx));
        cx.run_until_parked();
        workspace.update_in(cx, |this, window, cx| {
            this.prompts.push_back(fake());
            this.show_next_prompt(window, cx);
        });
        workspace.update(cx, |this, _| {
            let Some(Dialog::Prompt(prompt)) = &this.dialog else {
                panic!("no prompt");
            };
            assert!(prompt.rejected);
            assert_eq!(this.password_attempts.get("prueba"), Some(&1));
        });
    }

    #[gpui::test]
    fn a_connection_result_forgets_the_password_attempts(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        crate::dev::TEST_CONFIG.with(|config| *config.borrow_mut() = Some(dir.path().to_owned()));
        let (workspace, cx) =
            cx.add_window_view(|window, cx| Workspace::new(None, None, None, window, cx));
        cx.run_until_parked();
        workspace.update(cx, |this, _| {
            this.password_attempts.insert("prueba".into(), 3);
            this.clear_password_attempts("prueba");
            assert!(this.password_attempts.is_empty());
        });
    }

    #[gpui::test]
    fn cancelling_a_password_prompt_forgets_the_attempts(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        crate::dev::TEST_CONFIG.with(|config| *config.borrow_mut() = Some(dir.path().to_owned()));
        cx.update(bind_keys);
        let (workspace, cx) =
            cx.add_window_view(|window, cx| Workspace::new(None, None, None, window, cx));
        cx.run_until_parked();
        let fake = || askpass::Request::fake("prueba", "Password:", askpass::Kind::Password);
        workspace.update_in(cx, |this, window, cx| {
            this.prompts.push_back(fake());
            this.show_next_prompt(window, cx);
        });
        workspace.update_in(cx, |this, window, cx| this.confirm_dialog(window, cx));
        cx.run_until_parked();
        workspace.update(cx, |this, _| {
            assert_eq!(this.password_attempts.get("prueba"), Some(&1))
        });
        workspace.update_in(cx, |this, window, cx| {
            this.prompts.push_back(fake());
            this.show_next_prompt(window, cx);
        });
        workspace.update_in(cx, |this, window, cx| this.cancel_dialog(window, cx));
        cx.run_until_parked();
        workspace.update(cx, |this, _| assert!(this.password_attempts.is_empty()));
    }

    #[test]
    fn spec_fills_a_missing_socket_from_settings_or_detection() {
        let mut server = Server {
            id: "id".into(),
            name: "Name".into(),
            host: "host".into(),
            port: 22,
            user: "u".into(),
            auth: Auth::Agent {
                identity_pub: "/tmp/key.pub".into(),
                agent_socket: None,
            },
            initial_remote_path: None,
            pinned: false,
        };
        let spec = spec_with_socket(&server, Some(Path::new("/tmp/global.sock")), None);
        assert_eq!(
            spec.auth,
            Auth::Agent {
                identity_pub: "/tmp/key.pub".into(),
                agent_socket: Some("/tmp/global.sock".into()),
            }
        );
        let spec = spec_with_socket(&server, None, Some(Path::new("/tmp/detected.sock")));
        assert_eq!(
            spec.auth,
            Auth::Agent {
                identity_pub: "/tmp/key.pub".into(),
                agent_socket: Some("/tmp/detected.sock".into()),
            }
        );
        server.auth = Auth::Agent {
            identity_pub: "/tmp/key.pub".into(),
            agent_socket: Some("/tmp/own.sock".into()),
        };
        let spec = spec_with_socket(&server, Some(Path::new("/tmp/global.sock")), None);
        assert_eq!(
            spec.auth,
            Auth::Agent {
                identity_pub: "/tmp/key.pub".into(),
                agent_socket: Some("/tmp/own.sock".into()),
            }
        );
    }

    #[test]
    fn detection_fills_only_a_missing_agent_socket() {
        let mut spec = ConnectionSpec::new(
            "host".into(),
            22,
            "u".into(),
            Auth::Agent {
                identity_pub: "/tmp/key.pub".into(),
                agent_socket: None,
            },
        );
        assert_eq!(
            fill_detected_socket(&mut spec, Some(Path::new("/tmp/detected.sock"))),
            Some(PathBuf::from("/tmp/detected.sock"))
        );
        assert_eq!(
            spec.auth,
            Auth::Agent {
                identity_pub: "/tmp/key.pub".into(),
                agent_socket: Some("/tmp/detected.sock".into()),
            }
        );

        let mut spec = ConnectionSpec::new(
            "host".into(),
            22,
            "u".into(),
            Auth::Agent {
                identity_pub: "/tmp/key.pub".into(),
                agent_socket: Some("/tmp/own.sock".into()),
            },
        );
        assert_eq!(
            fill_detected_socket(&mut spec, Some(Path::new("/tmp/detected.sock"))),
            None
        );
        assert_eq!(
            spec.auth,
            Auth::Agent {
                identity_pub: "/tmp/key.pub".into(),
                agent_socket: Some("/tmp/own.sock".into()),
            }
        );
    }

    fn write_legacy(dir: &std::path::Path) {
        let mut text = String::new();
        for (id, name, favorite) in [
            ("id-zeta", "Zeta", true),
            ("id-bravo", "bravo", true),
            ("id-fixture", "Fixture", false),
            ("id-beta", "Beta", false),
        ] {
            text.push_str(&format!(
                "[[servers]]\nid = \"{id}\"\nname = \"{name}\"\nhost = \"h\"\nport = 22\nuser = \"u\"\nfavorite = {favorite}\n[servers.auth]\nkind = \"password\"\n\n"
            ));
        }
        fs::write(dir.join("servers.toml"), text).unwrap();
    }

    fn open<'a>(
        dir: &std::path::Path,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Workspace>, &'a mut VisualTestContext) {
        write_legacy(dir);
        dev::TEST_CONFIG.with(|config| *config.borrow_mut() = Some(dir.to_path_buf()));
        let (workspace, cx) =
            cx.add_window_view(|window, cx| Workspace::new(None, None, None, window, cx));
        cx.run_until_parked();
        (workspace, cx)
    }

    fn order(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<(String, bool)> {
        workspace.read_with(cx, |workspace, _| {
            workspace
                .servers
                .iter()
                .map(|server| (server.id.clone(), server.pinned))
                .collect()
        })
    }

    fn saved(dir: &std::path::Path) -> Vec<(String, bool)> {
        config::load(dir)
            .unwrap()
            .into_iter()
            .map(|server| (server.id, server.pinned))
            .collect()
    }

    fn pair(id: &str, pinned: bool) -> (String, bool) {
        (id.to_owned(), pinned)
    }

    fn row_bounds(cx: &mut VisualTestContext, id: &str) -> gpui::Bounds<gpui::Pixels> {
        let selector: &'static str = Box::leak(format!("server-row-{id}").into_boxed_str());
        cx.debug_bounds(selector)
            .unwrap_or_else(|| panic!("no row for {id}"))
    }

    /// Presses a card 20 px below its row top and moves just far enough to start
    /// the drag. Returns the cursor position at the start of the drag.
    fn grab(cx: &mut VisualTestContext, id: &str) -> gpui::Point<gpui::Pixels> {
        let row = row_bounds(cx, id);
        let none = Modifiers::none();
        let down = point(row.center().x, row.top() + px(20.));
        cx.simulate_mouse_move(down, None, none);
        cx.simulate_mouse_down(down, MouseButton::Left, none);
        let start = point(down.x, down.y + px(4.));
        cx.simulate_mouse_move(start, MouseButton::Left, none);
        assert!(
            cx.update(|_, cx| cx.has_active_drag()),
            "the drag did not start"
        );
        start
    }

    fn carry(cx: &mut VisualTestContext, to: gpui::Point<gpui::Pixels>) {
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    }

    fn release(cx: &mut VisualTestContext, at: gpui::Point<gpui::Pixels>) {
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        // Let the rows finish gliding, so the next grab finds them in their slots.
        for _ in 0..30 {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(50));
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
    }

    fn target(
        workspace: &Entity<Workspace>,
        cx: &mut VisualTestContext,
    ) -> Option<crate::sidebar::Target> {
        workspace.read_with(cx, |workspace, _| {
            workspace.reorder.as_ref().map(|reorder| reorder.target)
        })
    }

    fn slot(pinned: bool, index: usize) -> Option<crate::sidebar::Target> {
        Some(crate::sidebar::Target { pinned, index })
    }

    /// Five pinned servers a1..a5 and two unpinned ones b1, b2, in this order.
    fn open_many<'a>(
        dir: &std::path::Path,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Workspace>, &'a mut VisualTestContext) {
        let mut text = String::new();
        for (id, favorite) in [
            ("a1", true),
            ("a2", true),
            ("a3", true),
            ("a4", true),
            ("a5", true),
            ("b1", false),
            ("b2", false),
        ] {
            text.push_str(&format!(
                "[[servers]]\nid = \"{id}\"\nname = \"{id}\"\nhost = \"h\"\nport = 22\nuser = \"u\"\nfavorite = {favorite}\n[servers.auth]\nkind = \"password\"\n\n"
            ));
        }
        fs::write(dir.join("servers.toml"), text).unwrap();
        dev::TEST_CONFIG.with(|config| *config.borrow_mut() = Some(dir.to_path_buf()));
        let (workspace, cx) =
            cx.add_window_view(|window, cx| Workspace::new(None, None, None, window, cx));
        cx.run_until_parked();
        (workspace, cx)
    }

    fn ids(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
        order(workspace, cx)
            .into_iter()
            .map(|(id, pinned)| format!("{}{id}", if pinned { "*" } else { "" }))
            .collect()
    }

    #[gpui::test]
    async fn legacy_favorites_load_in_the_old_order_and_pinning_saves_version_two(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, cx) = open(dir.path(), cx);
        assert_eq!(
            order(&workspace, cx),
            [
                pair("id-bravo", true),
                pair("id-zeta", true),
                pair("id-beta", false),
                pair("id-fixture", false)
            ]
        );

        workspace.update(cx, |workspace, cx| workspace.toggle_pin("id-fixture", cx));
        cx.run_until_parked();
        let expected = [
            pair("id-bravo", true),
            pair("id-zeta", true),
            pair("id-fixture", true),
            pair("id-beta", false),
        ];
        assert_eq!(order(&workspace, cx), expected);
        assert_eq!(saved(dir.path()), expected);
        let text = fs::read_to_string(dir.path().join("servers.toml")).unwrap();
        assert!(
            text.contains("version = 2") && text.contains("pinned") && !text.contains("favorite")
        );
    }

    #[gpui::test]
    async fn scrolling_the_server_list_dismisses_its_row_menu(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, cx) = open_many(dir.path(), cx);
        let row = cx.debug_bounds("server-row-b1").unwrap().center();
        let position = cx.debug_bounds("server-row-a1").unwrap().center();

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_row_menu("b1", row, window, cx);
        });
        cx.run_until_parked();
        assert!(workspace.read_with(cx, |workspace, _| workspace.row_menu.is_some()));

        cx.simulate_event(gpui::ScrollEvent {
            position,
            delta: gpui::ScrollDelta::Lines(point(0., -3.)),
            ..Default::default()
        });

        workspace.update_in(cx, |workspace, window, _| {
            assert!(workspace.row_menu.is_none());
            assert!(workspace.focus.is_focused(window));
        });
    }

    #[gpui::test]
    async fn a_click_selects_without_starting_a_drag(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, cx) = open(dir.path(), cx);
        let row = cx.debug_bounds("server-row-id-beta").unwrap();
        let center = row.center();
        cx.simulate_mouse_move(center, None, Modifiers::none());
        cx.simulate_click(center, Modifiers::none());
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| cx.has_active_drag()));
        assert_eq!(
            workspace.read_with(cx, |workspace, _| workspace.selected.clone()),
            Some("id-beta".into())
        );
        // A jitter below GPUI's drag threshold is still a click.
        let none = Modifiers::none();
        let nudged = point(center.x + px(1.), center.y);
        cx.simulate_mouse_down(center, MouseButton::Left, none);
        cx.simulate_mouse_move(nudged, MouseButton::Left, none);
        assert!(!cx.update(|_, cx| cx.has_active_drag()));
        cx.simulate_mouse_up(nudged, MouseButton::Left, none);
        assert_eq!(order(&workspace, cx).len(), 4);
    }

    #[gpui::test]
    async fn a_card_dragged_by_one_and_six_tenths_rows_targets_two_slots_further(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, cx) = open_many(dir.path(), cx);
        let start = grab(cx, "a2");
        assert_eq!(target(&workspace, cx), slot(true, 1));
        let row = crate::sidebar::ROW_H;
        let at = |rows: f32| point(start.x, start.y + px(rows * row));
        carry(cx, at(0.4));
        assert_eq!(target(&workspace, cx), slot(true, 1));
        carry(cx, at(0.6));
        assert_eq!(target(&workspace, cx), slot(true, 2));
        carry(cx, at(1.4));
        assert_eq!(target(&workspace, cx), slot(true, 2));
        carry(cx, at(1.6));
        assert_eq!(target(&workspace, cx), slot(true, 3));
        release(cx, at(1.6));
        let expected = ["*a1", "*a3", "*a4", "*a2", "*a5", "b1", "b2"];
        assert_eq!(ids(&workspace, cx), expected);
        let saved = config::load(dir.path()).unwrap();
        assert_eq!(
            saved
                .iter()
                .map(|server| server.id.as_str())
                .collect::<Vec<_>>(),
            ["a1", "a3", "a4", "a2", "a5", "b1", "b2"]
        );
        assert!(workspace.read_with(cx, |workspace, _| workspace.reorder.is_none()));
        assert!(!cx.update(|_, cx| cx.has_active_drag()));
    }

    #[gpui::test]
    async fn crossing_the_divider_changes_the_group_and_saves_the_pin(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, cx) = open_many(dir.path(), cx);
        let start = grab(cx, "a5");
        assert_eq!(target(&workspace, cx), slot(true, 4));
        // Below the last pinned slot and the divider: the unpinned group. The open
        // slot moves with the card, so the card ends up over the group's second slot.
        let row = crate::sidebar::ROW_H;
        let at = |rows: f32| point(start.x, start.y + px(rows * row));
        carry(cx, at(0.3));
        assert_eq!(target(&workspace, cx), slot(true, 4));
        carry(cx, at(1.2));
        assert_eq!(target(&workspace, cx), slot(false, 1));
        carry(cx, at(1.5));
        assert_eq!(target(&workspace, cx), slot(false, 1));
        // The divider is crossed back once the card is above its shifted position.
        carry(cx, at(-0.5));
        assert_eq!(target(&workspace, cx), slot(true, 4));
        carry(cx, at(2.6));
        assert_eq!(target(&workspace, cx), slot(false, 2));
        release(cx, at(2.6));
        assert_eq!(
            ids(&workspace, cx),
            ["*a1", "*a2", "*a3", "*a4", "b1", "b2", "a5"]
        );
        let saved = config::load(dir.path()).unwrap();
        assert_eq!(
            saved
                .iter()
                .map(|server| (server.id.as_str(), server.pinned))
                .collect::<Vec<_>>(),
            [
                ("a1", true),
                ("a2", true),
                ("a3", true),
                ("a4", true),
                ("b1", false),
                ("b2", false),
                ("a5", false)
            ]
        );
        // An unpinned card dragged over the top of the pinned group pins it.
        grab(cx, "b2");
        let top = point(px(100.), row_bounds(cx, "a1").top() + px(4.));
        carry(cx, top);
        assert_eq!(target(&workspace, cx), slot(true, 0));
        release(cx, top);
        assert_eq!(
            ids(&workspace, cx),
            ["*b2", "*a1", "*a2", "*a3", "*a4", "b1", "a5"]
        );
    }

    #[gpui::test]
    async fn releasing_outside_the_list_or_pressing_escape_cancels_without_saving(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, cx) = open_many(dir.path(), cx);
        cx.update(|_, cx| bind_keys(cx));
        let before = fs::read_to_string(dir.path().join("servers.toml")).unwrap();
        let initial = ids(&workspace, cx);

        // Released over the main area.
        let start = grab(cx, "a2");
        carry(cx, point(start.x, start.y + px(100.)));
        assert_eq!(target(&workspace, cx), slot(true, 3));
        let outside = point(px(600.), px(300.));
        carry(cx, outside);
        release(cx, outside);
        assert_eq!(ids(&workspace, cx), initial);
        assert_eq!(
            fs::read_to_string(dir.path().join("servers.toml")).unwrap(),
            before
        );
        assert!(workspace.read_with(cx, |workspace, _| workspace.reorder.is_none()));
        assert!(!cx.update(|_, cx| cx.has_active_drag()));

        // Escape during the drag.
        let start = grab(cx, "a3");
        carry(cx, point(start.x, start.y + px(100.)));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(workspace.read_with(cx, |workspace, _| workspace.reorder.is_none()));
        assert!(!cx.update(|_, cx| cx.has_active_drag()));
        release(cx, point(start.x, start.y + px(100.)));
        assert_eq!(ids(&workspace, cx), initial);
        assert_eq!(
            fs::read_to_string(dir.path().join("servers.toml")).unwrap(),
            before
        );
    }

    #[gpui::test]
    async fn dropping_a_card_on_its_own_slot_changes_nothing(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, cx) = open_many(dir.path(), cx);
        let initial = ids(&workspace, cx);
        let start = grab(cx, "a3");
        carry(cx, point(start.x, start.y + px(10.)));
        assert_eq!(target(&workspace, cx), slot(true, 2));
        release(cx, point(start.x, start.y + px(10.)));
        assert_eq!(ids(&workspace, cx), initial);
    }

    #[gpui::test]
    async fn without_pinned_servers_the_heading_takes_a_dropped_card(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, cx) = open(dir.path(), cx);
        workspace.update(cx, |workspace, cx| {
            workspace.toggle_pin("id-bravo", cx);
        });
        cx.run_until_parked();
        workspace.update(cx, |workspace, cx| {
            workspace.toggle_pin("id-zeta", cx);
        });
        cx.run_until_parked();
        // Everything is unpinned now. Dragging above the list targets the pinned group.
        let first = order(&workspace, cx)[0].0.clone();
        assert!(!order(&workspace, cx)[0].1);
        let heading = cx.debug_bounds("sidebar-heading").unwrap().center();
        grab(cx, &first);
        carry(cx, heading);
        assert_eq!(target(&workspace, cx), slot(true, 0));
        release(cx, heading);
        assert!(order(&workspace, cx)[0].1);
        assert_eq!(order(&workspace, cx)[0].0, first);
    }

    #[gpui::test]
    async fn saving_stores_the_agent_key_and_edits_keep_their_place_and_pin(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, cx) = open(dir.path(), cx);
        let key = AgentKey {
            key_type: "ssh-ed25519".into(),
            blob: [&[0, 0, 0, 11][..], b"ssh-ed25519"].concat(),
            comment: "Server".into(),
        };
        let new = Server {
            id: String::new(),
            name: "New".into(),
            host: "n.example".into(),
            port: 22,
            user: "ana".into(),
            auth: Auth::Agent {
                identity_pub: PathBuf::new(),
                agent_socket: None,
            },
            initial_remote_path: None,
            pinned: false,
        };
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.persist(Some((new, Some(key.clone()))), None, window, cx);
        });
        cx.run_until_parked();

        let servers = config::load(dir.path()).unwrap();
        let added = servers.last().unwrap();
        assert!(!added.pinned);
        assert_eq!(added.name, "New");
        let Auth::Agent { identity_pub, .. } = &added.auth else {
            panic!("expected agent authentication");
        };
        assert_eq!(identity_pub.parent().unwrap(), dir.path().join("keys"));
        assert_eq!(
            agent::read_public_key(identity_pub).unwrap().fingerprint(),
            key.fingerprint()
        );
        assert_eq!(servers.len(), 5);

        // Editing the first pinned server keeps its position and its pin.
        let mut edited = servers[0].clone();
        edited.name = "bravo renombrado".into();
        edited.pinned = false;
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.persist(Some((edited, None)), Some("id-bravo".into()), window, cx);
        });
        cx.run_until_parked();
        let servers = config::load(dir.path()).unwrap();
        assert_eq!(servers[0].id, "id-bravo");
        assert_eq!(servers[0].name, "bravo renombrado");
        assert!(servers[0].pinned);
        assert_eq!(order(&workspace, cx)[0], pair("id-bravo", true));
    }

    #[gpui::test]
    async fn duplicating_a_server_saves_an_independent_copy(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let key = AgentKey {
            key_type: "ssh-ed25519".into(),
            blob: [&[0, 0, 0, 11][..], b"ssh-ed25519"].concat(),
            comment: "Server".into(),
        };
        let key_path = agent::store_public_key(dir.path(), &key).unwrap();
        let original = Server {
            id: "original".into(),
            name: "Servidor principal".into(),
            host: "h.example".into(),
            port: 2201,
            user: "ana".into(),
            auth: Auth::Agent {
                identity_pub: key_path.clone(),
                agent_socket: Some("/tmp/agente".into()),
            },
            initial_remote_path: Some("/srv/ñ".into()),
            pinned: true,
        };
        config::save(dir.path(), vec![original.clone()]).unwrap();
        dev::TEST_CONFIG.with(|config| *config.borrow_mut() = Some(dir.path().to_path_buf()));
        let (workspace, cx) =
            cx.add_window_view(|window, cx| Workspace::new(None, None, None, window, cx));
        cx.run_until_parked();

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_duplicate_form("original", window, cx)
        });
        cx.run_until_parked();
        workspace.read_with(cx, |workspace, cx| {
            let Some(Dialog::Form(form)) = &workspace.dialog else {
                panic!("the duplicate form is not open");
            };
            assert_eq!(form.id, None);
            let value = |field| form.input(field).read(cx).value();
            assert_eq!(value(Field::Name), "Servidor principal duplicate");
            assert_eq!(value(Field::Host), "h.example");
            assert_eq!(value(Field::Port), "2201");
            assert_eq!(value(Field::User), "ana");
            assert_eq!(value(Field::Socket), "/tmp/agente");
            assert_eq!(value(Field::RemotePath), "/srv/ñ");
            let submission = form.validated(cx).unwrap();
            assert_eq!(submission.server.name, "Servidor principal duplicate");
            assert_eq!(submission.server.auth, original.auth);
            assert!(submission.key.is_none());
        });

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.confirm_dialog(window, cx)
        });
        cx.run_until_parked();
        let servers = config::load(dir.path()).unwrap();
        assert_eq!(servers.len(), 2);
        assert_eq!(servers[0], original);
        let copy = &servers[1];
        assert_ne!(copy.id, original.id);
        assert!(!copy.pinned);
        assert_eq!(copy.name, "Servidor principal duplicate");
        assert_eq!(copy.auth, original.auth);
        assert_eq!(copy.initial_remote_path, original.initial_remote_path);

        // Deleting either server keeps the shared key file for the other one.
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_delete(original.id.clone(), window, cx)
        });
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.confirm_dialog(window, cx)
        });
        cx.run_until_parked();
        let remaining = config::load(dir.path()).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, copy.id);
        assert_eq!(remaining[0].auth, original.auth);
        assert!(key_path.exists());
    }

    #[gpui::test]
    async fn the_server_menu_keeps_its_tab_wrap_and_opens_mcp(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("mcp.toml"), "version = 1\nenabled = true\n").unwrap();
        let (workspace, cx) = open(dir.path(), cx);
        cx.update(|_, cx| bind_keys(cx));
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_row_menu("id-bravo", point(px(100.), px(100.)), window, cx)
        });
        cx.run_until_parked();
        let (first, last) = workspace.read_with(cx, |workspace, _| {
            let menu = workspace.row_menu.as_ref().unwrap();
            (menu.first.clone(), menu.last.clone())
        });
        cx.update(|window, cx| assert_eq!(window.focused(cx), Some(first.clone())));
        for _ in 0..5 {
            cx.simulate_keystrokes("tab");
            cx.run_until_parked();
        }
        cx.update(|window, cx| assert_eq!(window.focused(cx), Some(last.clone())));
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        cx.update(|window, cx| assert_eq!(window.focused(cx), Some(first)));
        for _ in 0..3 {
            cx.simulate_keystrokes("tab");
            cx.run_until_parked();
        }
        cx.simulate_keystrokes("enter");
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
        });
        cx.run_until_parked();
        workspace.read_with(cx, |workspace, _| assert!(workspace.mcp.is_open()));
    }

    #[gpui::test]
    async fn cancelling_a_connection_clears_its_attempts_and_prompt(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(bind_keys);
        let (workspace, cx) = open(dir.path(), cx);
        let id = order(&workspace, cx)[0].0.clone();
        let destination = workspace.read_with(cx, |this, _| {
            this.servers
                .iter()
                .find(|server| server.id == id)
                .unwrap()
                .display_name()
                .to_owned()
        });
        let cancel = ConnectCancel::new();
        let watched = cancel.clone();
        workspace.update_in(cx, |this, window, cx| {
            this.connections.insert(
                id.clone(),
                Connection::Connecting {
                    attempt: 3,
                    cancel,
                    can_cancel: true,
                },
            );
            this.password_attempts.insert(destination.clone(), 2);
            this.prompts.push_back(askpass::Request::fake(
                &destination,
                "Password:",
                askpass::Kind::Password,
            ));
            this.show_next_prompt(window, cx);
        });
        cx.run_until_parked();
        workspace.update_in(cx, |this, window, cx| {
            assert!(matches!(&this.dialog, Some(Dialog::Prompt(_))));
            this.cancel_connect(&id, window, cx);
        });
        cx.run_until_parked();
        assert!(watched.is_cancelled());
        workspace.update(cx, |this, _| {
            assert!(!this.connections.contains_key(&id));
            assert!(this.password_attempts.is_empty());
            assert!(this.prompts.is_empty());
            assert!(this.dialog.is_none());
        });
    }

    #[gpui::test]
    async fn escape_does_not_cancel_a_connection(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(bind_keys);
        let (workspace, cx) = open(dir.path(), cx);
        let id = order(&workspace, cx)[0].0.clone();
        workspace.update(cx, |this, _| {
            this.connections.insert(
                id.clone(),
                Connection::Connecting {
                    attempt: 1,
                    cancel: ConnectCancel::new(),
                    can_cancel: false,
                },
            );
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        workspace.update(cx, |this, _| {
            assert!(
                matches!(
                    this.connections.get(&id),
                    Some(Connection::Connecting { .. })
                ),
                "Escape must not cancel a connection"
            );
        });
    }

    #[gpui::test]
    async fn edit_server_only_appears_for_authentication_errors(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, cx) = open(dir.path(), cx);
        let id = order(&workspace, cx)[0].0.clone();
        let status = exit_status_one;
        let cases = vec![
            (
                Error::AuthFailed {
                    status: status(),
                    stderr: "x".into(),
                },
                true,
            ),
            (
                Error::HostKeyChanged {
                    status: status(),
                    stderr: "x".into(),
                },
                true,
            ),
            (
                Error::HostKeyRejected {
                    status: status(),
                    stderr: "x".into(),
                },
                true,
            ),
            (
                Error::ConnectFailed {
                    status: None,
                    stderr: "x".into(),
                },
                false,
            ),
            (Error::Io(std::io::Error::other("x")), false),
            (Error::Sftp("x".into()), false),
        ];
        for (error, expected) in cases {
            workspace.update(cx, |this, cx| {
                this.connections
                    .insert(id.clone(), Connection::Error(error));
                cx.notify();
            });
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            assert_eq!(cx.debug_bounds("edit-server").is_some(), expected);
            assert!(cx.debug_bounds("connect").is_some());
        }
    }

    #[gpui::test]
    async fn mouse_click_does_not_arm_the_keyboard_focus_ring_but_tab_does(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, cx) = open(dir.path(), cx);
        cx.update(|_, cx| bind_keys(cx));
        let row = cx.debug_bounds("server-row-id-bravo").unwrap();
        cx.simulate_click(row.center(), Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            workspace.read_with(cx, |this, _| this.selected.clone()),
            Some("id-bravo".into())
        );
        cx.update(|window, _| assert!(!window.last_input_was_keyboard()));
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        cx.update(|window, _| assert!(window.last_input_was_keyboard()));
    }

    #[gpui::test]
    async fn updater_button_paints_a_focus_ring_on_tab(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, cx) = open(dir.path(), cx);
        cx.update(|_, cx| bind_keys(cx));

        for state in [
            UpdateState::Idle,
            UpdateState::Available {
                release: test_release(),
                error: None,
            },
        ] {
            workspace.update(cx, |this, cx| {
                this.set_update_state(state);
                cx.notify();
            });
            let row = cx.debug_bounds("server-row-id-bravo").unwrap();
            cx.simulate_click(row.center(), Modifiers::none());
            cx.run_until_parked();

            let bounds = cx.debug_bounds("update-button").unwrap();
            assert_eq!(bounds.size, gpui::size(px(26.), px(26.)));
            let has_ring = |window: &mut Window, cx: &mut gpui::App| {
                let accent: gpui::Hsla = Theme::current(window, cx).accent.into();
                let bounds = bounds.scale(window.scale_factor());
                window
                    .painted_quads()
                    .iter()
                    .any(|quad| quad.bounds == bounds && quad.border_color == accent)
            };
            assert!(!cx.update(has_ring));

            let mut focused = false;
            for _ in 0..20 {
                cx.simulate_keystrokes("tab");
                cx.run_until_parked();
                if cx.update(has_ring) {
                    focused = true;
                    break;
                }
            }
            assert!(focused, "Tab should reveal the updater focus ring");
        }
    }

    #[gpui::test]
    async fn sidebar_icon_shows_tooltip(cx: &mut TestAppContext) {
        let executor = cx.executor();
        let dir = tempfile::tempdir().unwrap();
        let (_, cx) = open(dir.path(), cx);
        let button = cx.debug_bounds("settings").unwrap();
        cx.simulate_mouse_move(button.center(), None, Modifiers::none());
        executor.advance_clock(Duration::from_millis(600));
        cx.run_until_parked();
        assert!(cx.debug_bounds("tooltip").is_some());
        assert!(
            cx.debug_bounds(crate::keybindings::shortcut(
                "tooltip-title-Settings · ⌘,",
                "tooltip-title-Settings · Ctrl+,"
            ))
            .is_some()
        );
    }

    #[gpui::test]
    async fn updater_button_and_progress_bar_reflect_update_states(cx: &mut TestAppContext) {
        let executor = cx.executor();
        let dir = tempfile::tempdir().unwrap();
        let (workspace, cx) = open(dir.path(), cx);

        let release = test_release();
        for (state, expected, notes) in [
            (UpdateState::Idle, "Check for updates", false),
            (UpdateState::Checking, "Checking for updates…", false),
            (
                UpdateState::Available {
                    release: release.clone(),
                    error: None,
                },
                "Download update · v0.2.0",
                true,
            ),
            (
                UpdateState::Available {
                    release: vela_core::updater::ReleaseInfo {
                        changelog: None,
                        ..release.clone()
                    },
                    error: None,
                },
                "Download update · v0.2.0",
                false,
            ),
            (
                UpdateState::Available {
                    release: vela_core::updater::ReleaseInfo {
                        version: "0.1.3".into(),
                        is_downgrade: true,
                        changelog: None,
                        ..release.clone()
                    },
                    error: None,
                },
                "Return to the latest stable version · v0.1.3",
                false,
            ),
            (
                UpdateState::Installing {
                    release,
                    progress: 0.45,
                },
                "Installing update… 45%",
                false,
            ),
        ] {
            let (label, lines) = sidebar::update_tooltip(&state);
            assert_eq!(label, expected);
            assert_eq!(
                lines,
                if notes {
                    vec!["Faster transfers"]
                } else {
                    vec![]
                }
            );
            workspace.update(cx, |this, cx| {
                this.set_update_state(state);
                cx.notify();
            });
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            let button = cx.debug_bounds("update-button").unwrap();
            cx.simulate_mouse_move(button.center(), None, Modifiers::none());
            executor.advance_clock(Duration::from_millis(600));
            cx.run_until_parked();
            assert!(cx.debug_bounds("tooltip").is_some(), "{expected}");
            assert_eq!(cx.debug_bounds("tooltip-details").is_some(), notes);
            cx.simulate_mouse_move(point(px(1.), px(10.)), None, Modifiers::none());
        }
        let button_bounds = cx.debug_bounds("update-button").unwrap();
        let progress_bounds = cx.debug_bounds("update-progress").unwrap();
        assert!(
            progress_bounds.origin.y < button_bounds.origin.y,
            "the progress bar must appear above the footer row"
        );
    }

    pub(super) fn test_release() -> vela_core::updater::ReleaseInfo {
        vela_core::updater::ReleaseInfo {
            version: "0.2.0".into(),
            is_prerelease: false,
            is_downgrade: false,
            tag: "v0.2.0".into(),
            asset: "invalid/file".into(),
            url: String::new(),
            sig_url: String::new(),
            sha256: "0".repeat(64),
            size: 1024,
            notes_url: None,
            changelog: Some("## Changes\n- **Faster** transfers".into()),
        }
    }

    #[gpui::test]
    async fn available_update_requests_confirmation_and_can_be_dismissed(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let dir = tempfile::tempdir().unwrap();
        let (workspace, cx) = open(dir.path(), cx);
        let release = test_release();
        workspace.update(cx, |this, cx| {
            this.set_update_state(UpdateState::Available {
                release,
                error: None,
            });
            cx.notify();
        });
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let update = cx.debug_bounds("update-button").unwrap().center();
        for dismissal in ["Cancel", "Escape", "Backdrop"] {
            cx.simulate_click(update, Modifiers::none());
            assert!(cx.debug_bounds("update-changelog").is_some());
            workspace.read_with(cx, |this, _| {
                assert!(matches!(this.dialog, Some(Dialog::Update)));
                assert!(matches!(
                    this.update_state,
                    UpdateState::Available { error: None, .. }
                ));
            });
            match dismissal {
                "Cancel" => {
                    let button = cx.debug_bounds("dialog-cancel").unwrap().center();
                    cx.simulate_click(button, Modifiers::none());
                }
                "Escape" => cx.simulate_keystrokes("escape"),
                _ => cx.simulate_click(point(px(8.), px(48.)), Modifiers::none()),
            }
            workspace.read_with(cx, |this, _| {
                assert!(this.dialog.is_none(), "{dismissal}");
                assert!(matches!(
                    this.update_state,
                    UpdateState::Available { error: None, .. }
                ));
            });
        }

        cx.simulate_click(update, Modifiers::none());
        let confirm = cx.debug_bounds("dialog-confirm").unwrap().center();
        cx.simulate_click(confirm, Modifiers::none());
        workspace.read_with(cx, |this, _| {
            assert!(this.dialog.is_none());
            // The mock release fails validation before any download or replacement.
            match &this.update_state {
                UpdateState::Installing { .. } => {}
                UpdateState::Available {
                    error: Some(error), ..
                } => {
                    assert!(error.contains("invalid filename"), "{error}");
                }
                state => panic!("expected the install to start, got {state:?}"),
            }
        });
    }
}
