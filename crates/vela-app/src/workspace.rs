//! The workspace state and its actions: the server list, connections through
//! vela-core, askpass prompts, the server form and the dialogs. Background
//! results come back through the [`Inbox`] and are applied in `poll`.

use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use rune::{TextEdit, Tx};
use vela_core::{
    Auth, Client, ConnectCancel, ConnectionSpec, Error, Session,
    agent::{self, AgentError, AgentKey},
    askpass,
    config::{self, Server},
    settings::Settings,
    updater::{CheckOutcome, InstallEvent, InstallTarget, RelaunchTarget, ReleaseInfo},
};

use crate::{
    components::session_switch::SessionView,
    dev,
    form::{self, Errors, Field, Form},
    security::Security,
    settings::SettingsPage,
    sidebar::{self, RowAction, RowMenu, ServerReorder},
    terminal::{self, Terminals},
    theme::Appearance,
    worker::{Inbox, block_on},
};

/// A connection stays cancellable for seven seconds, so a failed host does not
/// show a destructive action before the user has had time to read the state.
pub const CONNECT_CANCEL_DELAY: Duration = Duration::from_secs(7);

// One per server: the size difference does not matter.
#[allow(clippy::large_enum_variant)]
pub enum Connection {
    Connecting {
        attempt: u64,
        cancel: ConnectCancel,
        since: Instant,
    },
    Connected {
        session: Session,
        security: Security,
        view: SessionView,
        terminals: Terminals,
        files: Box<crate::files::Files>,
    },
    Disconnecting,
    Error(Error),
}

impl Connection {
    pub fn can_cancel(&self) -> bool {
        matches!(self, Self::Connecting { since, .. } if since.elapsed() >= CONNECT_CANCEL_DELAY)
    }
}

pub enum UpdateState {
    Idle,
    Checking,
    Available {
        release: ReleaseInfo,
        error: Option<String>,
    },
    Installing {
        release: ReleaseInfo,
        progress: f32,
    },
}

pub struct Prompt {
    pub request: askpass::Request,
    /// `None` for a host key confirmation, which has no answer to type.
    pub input: Option<TextEdit>,
    pub rejected: bool,
}

pub enum Dialog {
    Form(Box<Form>),
    Delete(String),
    Prompt(Box<Prompt>),
    Update,
    Edit(crate::files::edits::EditDialog),
    EmptyEdits,
    /// Settings → Appearance: the id of the user theme to delete.
    DeleteTheme(String),
}

pub enum Event {
    Loaded(std::io::Result<(PathBuf, Vec<Server>, Option<PathBuf>)>),
    Prompt(askpass::Request),
    Connected {
        id: String,
        attempt: u64,
        cancel: ConnectCancel,
        destination: String,
        socket: Option<PathBuf>,
        result: Result<(Session, PathBuf), Error>,
    },
    Closed {
        id: String,
        session: Session,
    },
    Disconnected {
        id: String,
        result: Result<(), Error>,
    },
    Saved(std::io::Result<(Vec<Server>, Option<Server>, Option<String>)>),
    Reordered {
        servers: Vec<Server>,
        previous: Vec<Server>,
        result: std::io::Result<()>,
    },
    Keys {
        request: u64,
        noted: Option<(String, bool)>,
        result: Result<Vec<AgentKey>, AgentError>,
    },
    Warning {
        server: Server,
        warning: Option<String>,
        socket: Option<PathBuf>,
    },
    UpdateChecked(u64, Result<CheckOutcome, String>),
    UpdateProgress(f32),
    UpdateInstalled {
        include_prereleases: bool,
        result: Result<RelaunchTarget, String>,
    },
    /// The installed update may start now that everything has shut down.
    Relaunch(RelaunchTarget),
    /// The 120 ms the finished progress bar stays up have passed.
    Restart(RelaunchTarget),
    Settings(crate::settings::Event),
    /// A terminal's PTY redrew or its session changed.
    Terminal,
    Mcp(Box<crate::mcp::Event>),
    ExternalTerminals(Vec<crate::external_terminal::Installed>),
    /// The imported terminal configuration, read for this generation.
    TerminalConfig(u64, Box<vela_terminal::imported::ImportedConfig>),
    /// The font-size debounce for this generation elapsed.
    SaveFontSize(u64),
    ExternalTerminal {
        server: String,
        tab: Option<u64>,
        result: Result<(), String>,
    },
    /// Nothing to apply; a timer elapsed.
    Tick,
}

/// What the view last read from the system and the window.
#[derive(Clone, Copy, Debug, Default)]
pub struct Environment {
    pub dark: bool,
    pub reduced_transparency: bool,
    pub reduced_motion: bool,
    pub width: f32,
    /// The window's height below the title bar the view draws.
    pub height: f32,
    /// That title bar's height, on macOS.
    pub titlebar: f32,
}

pub struct Workspace {
    pub dir: Option<PathBuf>,
    pub servers: Vec<Server>,
    pub loading: bool,
    pub config_error: Option<&'static str>,
    pub selected: Option<String>,
    pub connections: HashMap<String, Connection>,
    pub client: Option<Client>,
    pub settings: Settings,
    /// The Bitwarden socket detected at startup, or empty.
    pub agent_socket: String,
    pub dialog: Option<Dialog>,
    pub prompts: VecDeque<askpass::Request>,
    pub password_attempts: HashMap<String, u32>,
    pub row_menu: Option<RowMenu>,
    pub reorder: Option<ServerReorder>,
    pub saving: bool,
    pub show_stderr: bool,
    pub sidebar_visible: bool,
    pub update_state: UpdateState,
    /// How the last check ended, for Settings → Updates: `Ok` when it was
    /// answered.
    pub update_outcome: Option<Result<(), String>>,
    pub warnings: HashMap<String, String>,
    pub edits_popover: bool,
    pub security_hover: bool,
    pub settings_page: SettingsPage,
    pub appearance: Appearance,
    /// The window as the last frame saw it, for actions outside the view.
    pub environment: std::cell::Cell<Environment>,
    pub update_checks: u64,
    /// Set once Vela starts to quit, or to restart into an update.
    pub quitting: bool,
    /// What is left to close off the UI thread while Vela quits.
    shutdown: Option<Shutdown>,
    connect_attempts: u64,
    key_requests: u64,
    pub inbox: Inbox<Event>,
    /// What every terminal shares: imported configuration, font size, copy
    /// on select, palette source and the external terminals.
    pub terminals_shared: terminal::Shared,
    /// The Files split, column widths and sorting every connection shares.
    pub files_layout: crate::files::layout::FileLayout,
    pub files_saved: u64,
    /// Expanded folders per server, kept across reconnects.
    pub pane_memory: HashMap<String, crate::files::PaneMemory>,
    /// The server each connection shows in its left pane.
    pub left_sources: HashMap<String, String>,
    /// The connection whose left source menu is open.
    pub left_menu: Option<String>,
    pub finder: crate::files::finder::SharedFinder,
    pub edits: crate::files::edits::Edits,
    pub mcp: crate::mcp::McpView,
    pub mcp_live: crate::mcp::live::Live,
    /// Where the double click being handled fell in a text field.
    pub double_click: Option<usize>,
    /// The window has the system's focus.
    pub window_active: bool,
}

/// What outlives the workspace's own state while Vela quits: the agents'
/// broker, the terminals and the `ssh` processes of every connection.
pub struct Shutdown {
    mcp: std::sync::mpsc::Receiver<()>,
    terminals: Vec<std::thread::JoinHandle<()>>,
    client: Option<Client>,
}

impl Shutdown {
    /// Blocks until everything has closed. Off the UI thread.
    pub fn wait(self) {
        let _ = self.mcp.recv();
        for terminal in self.terminals {
            let _ = terminal.join();
        }
        if let Some(client) = self.client {
            block_on(client.shutdown());
        }
    }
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
fn redetect_socket(spec: &mut ConnectionSpec) -> Option<PathBuf> {
    if !matches!(
        spec.auth,
        Auth::Agent {
            agent_socket: None,
            ..
        }
    ) {
        return None;
    }
    let socket = vela_core::bitwarden_agent_sockets().into_iter().next();
    if let Auth::Agent { agent_socket, .. } = &mut spec.auth {
        agent_socket.clone_from(&socket);
    }
    socket
}

fn identity_warning(client: &Client, spec: ConnectionSpec) -> Option<String> {
    match block_on(client.effective_identities(spec.clone())) {
        Ok(identities) if identities.len() > 1 => {
            let identity = spec.auth.identity_file()?;
            let mut skipped_selected = false;
            let extra = identities
                .into_iter()
                .filter(|path| {
                    if !skipped_selected && *path == identity {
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

pub(crate) fn exit_status_one() -> std::process::ExitStatus {
    #[cfg(unix)]
    {
        std::os::unix::process::ExitStatusExt::from_raw(256)
    }
    #[cfg(windows)]
    {
        std::os::windows::process::ExitStatusExt::from_raw(1)
    }
}

pub(crate) fn fake_release() -> ReleaseInfo {
    ReleaseInfo {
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
    }
}

impl Workspace {
    pub fn new(client: Option<Client>, settings: Settings) -> Self {
        let files_settings = settings.files;
        let inbox: Inbox<Event> = Inbox::default();
        let edits = crate::files::edits::Edits::new(inbox.sibling());
        let mut terminals_shared = terminal::Shared::new(dev::terminal_font_size());
        terminals_shared.apply_saved(settings.terminal_font_size);
        terminals_shared.copy_on_select = settings.terminal_copy_on_select;
        terminals_shared.color_source = settings.terminal_colors;
        terminals_shared.external.preferred = settings.external_terminal.clone();
        Self {
            dir: None,
            servers: Vec::new(),
            loading: true,
            config_error: None,
            selected: None,
            connections: HashMap::new(),
            client,
            settings,
            agent_socket: String::new(),
            dialog: None,
            prompts: VecDeque::new(),
            password_attempts: HashMap::new(),
            row_menu: None,
            reorder: None,
            saving: false,
            show_stderr: false,
            sidebar_visible: !dev::hide_sidebar(),
            update_state: UpdateState::Idle,
            update_outcome: None,
            warnings: HashMap::new(),
            edits_popover: false,
            security_hover: false,
            settings_page: SettingsPage::default(),
            appearance: Appearance::default(),
            environment: Default::default(),
            update_checks: 0,
            quitting: false,
            shutdown: None,
            connect_attempts: 0,
            key_requests: 0,
            inbox,
            files_layout: crate::files::layout::FileLayout {
                settings: files_settings,
                ..Default::default()
            },
            files_saved: 0,
            pane_memory: HashMap::new(),
            left_sources: HashMap::new(),
            left_menu: None,
            finder: Default::default(),
            edits,
            terminals_shared,
            mcp: Default::default(),
            mcp_live: Default::default(),
            double_click: None,
            window_active: true,
        }
    }

    /// A workspace that shows servers from the first frame, for tests.
    #[cfg(test)]
    pub fn with_servers(dir: PathBuf, servers: Vec<Server>) -> Self {
        let mut ws = Self::new(None, Settings::default());
        ws.selected = servers.first().map(|server| server.id.clone());
        ws.dir = Some(dir);
        ws.servers = servers;
        ws
    }

    /// Starts the background load and the askpass prompt loop.
    pub fn start(&mut self) {
        // Resolved here: the test override is per thread.
        let dir = dev::config_directory();
        self.inbox.spawn("load", move || {
            Event::Loaded((|| {
                let dir = dir?;
                let servers = config::load(&dir)?;
                let agent = vela_core::bitwarden_agent_sockets().into_iter().next();
                Ok((dir, servers, agent))
            })())
        });
        if !cfg!(test) {
            self.inbox.spawn("external-terminals", || {
                Event::ExternalTerminals(crate::external_terminal::detect())
            });
        }
        if let Some(client) = self.client.clone() {
            self.inbox.spawn_with("prompts", move |inbox| {
                while let Some(request) = block_on(client.next_prompt()) {
                    inbox.push(Event::Prompt(request));
                }
            });
        }
    }

    /// Applies queued background results. True when anything changed.
    pub fn poll(&mut self, tx: &mut Tx) -> bool {
        let events = self.inbox.take();
        let mut changed = !events.is_empty();
        for event in events {
            self.apply(event, tx);
        }
        changed |= self.poll_terminals(tx);
        changed |= self.poll_files(tx);
        changed |= self.poll_mcp(tx);
        // Timers (the cancel delay, the agent unlock hint) only need a redraw.
        changed |= self.pending_timer();
        changed
    }

    fn pending_timer(&self) -> bool {
        let cancel = self.connections.values().any(|connection| {
            matches!(connection, Connection::Connecting { since, .. }
                if since.elapsed() >= CONNECT_CANCEL_DELAY
                    && since.elapsed() < CONNECT_CANCEL_DELAY + Duration::from_millis(500))
        });
        let hint = matches!(&self.dialog, Some(Dialog::Form(form))
            if matches!(form.keys, form::Keys::Loading(since)
                if since.elapsed() >= form::UNLOCK_HINT_AFTER
                    && since.elapsed() < form::UNLOCK_HINT_AFTER + Duration::from_millis(500)));
        cancel || hint
    }

    pub fn apply(&mut self, event: Event, tx: &mut Tx) {
        match event {
            Event::Loaded(result) => self.loaded(result, tx),
            Event::Prompt(request) => {
                self.prompts.push_back(request);
                if matches!(&self.dialog, Some(Dialog::Prompt(prompt)) if !prompt.request.is_pending())
                {
                    self.finish_dialog(tx);
                } else {
                    self.show_next_prompt(tx);
                }
            }
            Event::Connected {
                id,
                attempt,
                cancel,
                destination,
                socket,
                result,
            } => self.connected(id, attempt, cancel, destination, socket, result, tx),
            Event::Closed { id, session } => {
                if matches!(self.connections.get(&id), Some(Connection::Connected { session: current, .. }) if current.same_connection(&session))
                {
                    self.files_disconnected(&id, &session);
                    self.connections.insert(
                        id,
                        Connection::Error(
                            std::io::Error::new(
                                std::io::ErrorKind::BrokenPipe,
                                "SSH connection closed",
                            )
                            .into(),
                        ),
                    );
                }
            }
            Event::Disconnected { id, result } => match result {
                Ok(()) => {
                    self.connections.remove(&id);
                }
                Err(error) if self.servers.iter().any(|server| server.id == id) => {
                    self.connections.insert(id, Connection::Error(error));
                }
                Err(_) => {
                    self.connections.remove(&id);
                }
            },
            Event::Saved(result) => self.saved(result, tx),
            Event::Reordered {
                servers,
                previous,
                result,
            } => {
                self.saving = false;
                if result.is_ok() {
                    self.config_error = None;
                } else {
                    if self.servers == servers {
                        self.servers = previous;
                    }
                    self.config_error = Some("Couldn't save servers.toml.");
                }
            }
            Event::Keys {
                request,
                noted,
                result,
            } => {
                if let Some(Dialog::Form(form)) = &mut self.dialog {
                    if let Some((socket, bitwarden)) = &noted {
                        form.note_socket(socket, *bitwarden);
                    }
                    form.finish_listing(request, result);
                }
            }
            Event::Warning {
                server,
                warning,
                socket,
            } => {
                if let Some(socket) = socket {
                    self.agent_socket = socket.to_string_lossy().into_owned();
                }
                if let Some(warning) = warning
                    && self.servers.contains(&server)
                {
                    self.warnings.insert(server.id, warning);
                }
            }
            Event::UpdateChecked(check, result) => {
                if check != self.update_checks
                    || !matches!(self.update_state, UpdateState::Checking)
                {
                    return;
                }
                self.update_outcome = Some(result.as_ref().map(|_| ()).map_err(Clone::clone));
                self.update_state = match result {
                    Ok(CheckOutcome::UpdateAvailable(release)) => {
                        dev::log(format_args!("update available: v{}", release.version));
                        UpdateState::Available {
                            release: *release,
                            error: None,
                        }
                    }
                    Ok(CheckOutcome::UpToDate) => {
                        dev::log("update: Vela is up to date");
                        UpdateState::Idle
                    }
                    Err(error) => {
                        dev::log(format_args!("update: {error}"));
                        UpdateState::Idle
                    }
                };
            }
            Event::UpdateProgress(value) => self.set_update_progress(value),
            Event::UpdateInstalled {
                include_prereleases,
                result,
            } => self.update_installed(include_prereleases, result),
            Event::Restart(target) => self.request_restart(target),
            Event::Relaunch(target) => self.relaunch(&target, tx),
            Event::Settings(event) => self.settings_event(event, tx),
            Event::Terminal => {}
            Event::Mcp(event) => self.mcp_event(*event, tx),
            Event::ExternalTerminals(installed) => {
                self.terminals_shared.external.installed = installed;
                self.refresh_terminal_menu();
                self.read_terminal_config();
            }
            Event::TerminalConfig(generation, config) => {
                self.terminal_config_read(generation, *config);
            }
            Event::SaveFontSize(generation) => {
                if generation == self.terminals_shared.font_generation {
                    self.save_settings(self.settings.clone());
                }
            }
            Event::ExternalTerminal {
                server,
                tab,
                result,
            } => {
                if let Err(error) = result {
                    dev::log(format_args!("External terminal: {error}"));
                    if let Some(id) = tab
                        && let Some(pane) = self.terminal_mut(&server, id)
                    {
                        pane.external_launch_error(error);
                    }
                }
            }
            Event::Tick => {}
        }
    }

    fn loaded(
        &mut self,
        result: std::io::Result<(PathBuf, Vec<Server>, Option<PathBuf>)>,
        tx: &mut Tx,
    ) {
        self.loading = false;
        let (dir, servers, agent) = match result {
            Ok(loaded) => loaded,
            Err(error) => {
                self.config_error = Some(if error.kind() == std::io::ErrorKind::InvalidData {
                    "servers.toml contains errors. Fix them before editing servers in Vela."
                } else {
                    "Couldn't read the server configuration."
                });
                return;
            }
        };
        self.selected = servers.first().map(|server| server.id.clone());
        // Tests never touch the real edit cache.
        if !cfg!(test) {
            self.load_edits(&dir, tx);
        }
        self.dir = Some(dir);
        self.servers = servers;
        self.agent_socket =
            agent.map_or_else(String::new, |path| path.to_string_lossy().into_owned());
        self.migrate_default_socket();
        self.apply_dev_hooks(tx);
    }

    pub(crate) fn find(&self, name: &str) -> Option<String> {
        self.servers
            .iter()
            .find(|server| server.display_name() == name)
            .map(|server| server.id.clone())
    }

    /// The `VELA_DEV_*` states.
    fn apply_dev_hooks(&mut self, tx: &mut Tx) {
        if let Some(state) = dev::server_state()
            && let Some(id) = self.selected.clone()
        {
            let connection = match state {
                dev::ServerState::Connecting => Connection::Connecting {
                    attempt: 0,
                    cancel: ConnectCancel::new(),
                    since: Instant::now(),
                },
                dev::ServerState::ConnectingCancel => Connection::Connecting {
                    attempt: 0,
                    cancel: ConnectCancel::new(),
                    since: Instant::now()
                        .checked_sub(CONNECT_CANCEL_DELAY)
                        .unwrap_or_else(Instant::now),
                },
                dev::ServerState::Error | dev::ServerState::ErrorDetails => {
                    self.show_stderr = state == dev::ServerState::ErrorDetails;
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
            self.connections.insert(id, connection);
        }
        let preview = dev::update_state();
        if let Some(preview) = preview {
            self.update_state = match preview {
                dev::UpdatePreview::Checking => UpdateState::Checking,
                dev::UpdatePreview::Available | dev::UpdatePreview::Confirm => {
                    UpdateState::Available {
                        release: fake_release(),
                        error: None,
                    }
                }
                dev::UpdatePreview::Installing(progress) => UpdateState::Installing {
                    release: fake_release(),
                    progress,
                },
                dev::UpdatePreview::Error => UpdateState::Available {
                    release: fake_release(),
                    error: Some("Couldn't download the update.".into()),
                },
            };
            if preview == dev::UpdatePreview::Confirm {
                self.confirm_update(tx);
            }
        }
        if !cfg!(test) && preview.is_none() {
            self.check_for_updates(tx);
        }
        if let Some(name) = dev::autoconnect()
            && let Some(id) = self.find(&name)
        {
            self.select(&id);
            self.connect(&id, tx);
        }
        if let Some(name) = dev::row_menu()
            && let Some(id) = self.find(&name)
        {
            self.select(&id);
            if let Some((x, y)) = sidebar::row_centre(&self.servers, &id) {
                let titlebar = self.environment.get().titlebar;
                self.open_row_menu(&id, x, y + titlebar, tx);
            }
        }
        if let Some((name, dy)) = dev::drag()
            && let Some(id) = self.find(&name)
        {
            self.hold_reorder(&id, dy);
        }
        match dev::form() {
            Some(dev::FormRequest::New) => self.open_form(None, tx),
            Some(dev::FormRequest::Edit(name)) => {
                if let Some(id) = self.find(&name) {
                    self.open_form(Some(&id), tx);
                }
            }
            Some(dev::FormRequest::Duplicate(name)) => {
                if let Some(id) = self.find(&name) {
                    self.open_duplicate_form(&id, tx);
                }
            }
            None => {}
        }
        #[cfg(any(test, feature = "dev"))]
        if dev::prompt().as_deref() == Some("password-rejected") {
            self.password_attempts.insert("example".into(), 1);
            self.prompts.push_back(askpass::Request::fake(
                "example",
                "Password for 'example':",
                askpass::Kind::Password,
            ));
            self.show_next_prompt(tx);
        }
        self.dev_open_settings(tx);
        self.load_mcp();
        self.dev_open_mcp(tx);
    }

    pub fn spec_for(&self, server: &Server) -> ConnectionSpec {
        let detected = (!self.agent_socket.is_empty()).then(|| Path::new(&self.agent_socket));
        spec_with_socket(server, self.settings.agent_socket.as_deref(), detected)
    }

    pub fn effective_socket(&self) -> Option<&Path> {
        self.settings
            .agent_socket
            .as_deref()
            .or_else(|| (!self.agent_socket.is_empty()).then(|| Path::new(&self.agent_socket)))
    }

    pub fn selected_server(&self) -> Option<&Server> {
        let id = self.selected.as_ref()?;
        self.servers.iter().find(|server| &server.id == id)
    }

    pub fn select(&mut self, id: &str) {
        if self.selected.as_deref() != Some(id) {
            self.show_stderr = false;
            self.edits_popover = false;
            if let Some(Connection::Connected { terminals, .. }) = self.connections.get_mut(id) {
                terminals.switched = false;
            }
        }
        self.selected = Some(id.to_owned());
        self.row_menu = None;
    }

    /// A click on a row: selects it and focuses what its connection shows.
    pub fn select_session(&mut self, id: &str, tx: &mut Tx) {
        self.select(id);
        self.focus_session(tx);
    }

    pub fn toggle_sidebar(&mut self) {
        self.sidebar_visible = !self.sidebar_visible;
        self.row_menu = None;
    }

    // ----- Connections -----

    pub fn connect(&mut self, id: &str, tx: &mut Tx) {
        if self.saving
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
                since: Instant::now(),
            },
        );
        self.show_stderr = false;
        tx.wake_after(CONNECT_CANCEL_DELAY);
        let mut spec = self.spec_for(&server);
        dev::isolate_known_hosts(&mut spec);
        let destination = spec.destination();
        self.inbox.spawn("connect", move || {
            let socket = redetect_socket(&mut spec);
            let result = block_on(async {
                let session = client.connect_with_cancel(spec, cancel.clone()).await?;
                dev::log(format_args!("connected {}", server.display_name()));
                dev::log(Security::new(session.kex()).log_line());
                if cancel.is_cancelled() {
                    let _ = session.disconnect().await;
                    return Err(Error::Cancelled);
                }
                let path = match server.initial_remote_path.clone() {
                    Some(path) if vela_core::path::is_remote_absolute(&path) => {
                        Ok(vela_core::path::remote(&path).into_owned())
                    }
                    Some(path) => session
                        .home_dir()
                        .await
                        .map(|home| vela_core::path::join_remote(&home, path)),
                    None => session.home_dir().await,
                };
                match path {
                    Ok(path) => Ok((session, path)),
                    Err(error) => {
                        let _ = session.disconnect().await;
                        Err(error)
                    }
                }
            });
            if result.is_err() {
                dev::log(format_args!(
                    "connection failed for {}",
                    server.display_name()
                ));
            }
            Event::Connected {
                id: server.id.clone(),
                attempt,
                cancel,
                destination,
                socket,
                result,
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn connected(
        &mut self,
        id: String,
        attempt: u64,
        cancel: ConnectCancel,
        destination: String,
        socket: Option<PathBuf>,
        result: Result<(Session, PathBuf), Error>,
        tx: &mut Tx,
    ) {
        if let Some(socket) = socket {
            self.agent_socket = socket.to_string_lossy().into_owned();
        }
        let stale = match self.connections.get(&id) {
            Some(Connection::Connecting {
                attempt: current, ..
            }) => *current != attempt,
            _ => true,
        };
        if cancel.is_cancelled() || stale {
            if let Ok((session, _)) = result {
                self.inbox.spawn("disconnect", move || {
                    let _ = block_on(session.disconnect());
                    Event::Tick
                });
            }
            return;
        }
        if let Some(name) = self
            .servers
            .iter()
            .find(|server| server.id == id)
            .map(|server| server.display_name().to_owned())
        {
            self.password_attempts.remove(&name);
        }
        self.password_attempts.remove(&destination);
        if matches!(&self.dialog, Some(Dialog::Prompt(prompt)) if !prompt.request.is_pending()) {
            self.finish_dialog(tx);
        }
        let state = match result {
            Ok((session, path)) => {
                let watched = session.clone();
                let closed_id = id.clone();
                self.inbox.spawn("closed", move || {
                    block_on(watched.closed());
                    Event::Closed {
                        id: closed_id,
                        session: watched,
                    }
                });
                let name = self
                    .servers
                    .iter()
                    .find(|server| server.id == id)
                    .map_or_else(String::new, |server| server.display_name().to_owned());
                let files = self.new_files(&id, &name, session.clone(), path);
                Connection::Connected {
                    security: Security::of(&session),
                    session,
                    view: SessionView::Files,
                    terminals: Terminals::default(),
                    files,
                }
            }
            Err(error) => Connection::Error(error),
        };
        let connected = matches!(state, Connection::Connected { .. });
        self.connections.insert(id.clone(), state);
        if connected {
            self.files_connected(&id, tx);
            if self.selected.as_deref() == Some(id.as_str())
                && self.dialog.is_none()
                && self.row_menu.is_none()
            {
                self.focus_session(tx);
            }
        } else {
            self.update_left_dependents(&id, false);
        }
        if connected && dev::terminal_view() {
            self.open_dev_terminals(&id, tx);
        }
    }

    /// Stops an in-flight connection without reporting an error. The core owns
    /// the SSH processes, so cancelling its handle reaps them as well.
    pub fn cancel_connect(&mut self, id: &str, tx: &mut Tx) {
        let Some(Connection::Connecting { cancel, .. }) = self.connections.remove(id) else {
            return;
        };
        cancel.cancel();
        self.update_left_dependents(id, false);
        let Some(server) = self.servers.iter().find(|server| server.id == id) else {
            return;
        };
        let display_name = server.display_name().to_owned();
        let destination = self.spec_for(server).destination();
        self.password_attempts.remove(&display_name);
        self.password_attempts.remove(&destination);
        self.prompts
            .retain(|request| request.destination != destination);
        if matches!(&self.dialog, Some(Dialog::Prompt(prompt)) if prompt.request.destination == destination)
        {
            self.finish_dialog(tx);
        }
    }

    pub fn disconnect(&mut self, id: &str) {
        if !matches!(self.connections.get(id), Some(Connection::Connected { .. })) {
            return;
        }
        let Some(Connection::Connected { session, .. }) = self
            .connections
            .insert(id.into(), Connection::Disconnecting)
        else {
            return;
        };
        self.security_hover = false;
        self.files_disconnected(id, &session);
        let id = id.to_owned();
        self.inbox.spawn("disconnect", move || Event::Disconnected {
            result: block_on(session.disconnect()),
            id,
        });
    }

    // ----- Row menu and reordering -----

    /// Opens a server's menu. The selection stays as it is: the menu acts on
    /// its own server.
    pub fn open_row_menu(&mut self, id: &str, x: f32, y: f32, tx: &mut Tx) {
        if self.dialog.is_some() || self.reorder.is_some() {
            return;
        }
        self.row_menu = Some(RowMenu {
            id: id.to_owned(),
            x,
            y,
            mcp: self.mcp_header_status(id).is_visible(),
        });
        tx.focus_when_shown(format!("{}/0", sidebar::MENU_KEY), false);
    }

    /// Closes the menu. Rune gives the focus back to what had it before.
    pub fn dismiss_row_menu(&mut self) {
        self.row_menu = None;
    }

    pub fn row_menu_action(&mut self, action: RowAction, tx: &mut Tx) {
        let Some(menu) = self.row_menu.take() else {
            return;
        };
        let id = menu.id;
        let disconnect = matches!(action, RowAction::Session)
            && matches!(
                self.connections.get(&id),
                Some(Connection::Connected { .. })
            );
        if !disconnect && !matches!(action, RowAction::Pin) {
            // The menu kept a rename open. What follows takes its focus.
            self.commit_renames(tx);
        }
        match action {
            RowAction::Session => {
                if disconnect {
                    self.disconnect(&id);
                } else {
                    // Its progress and prompts appear on its page.
                    self.select(&id);
                    tx.focus(sidebar::select_key(&id), false);
                    self.connect(&id, tx);
                }
            }
            RowAction::Pin => self.toggle_pin(&id),
            RowAction::Edit => self.open_form(Some(&id), tx),
            RowAction::Mcp => self.open_mcp_server(id, tx),
            RowAction::Duplicate => self.open_duplicate_form(&id, tx),
            RowAction::Delete => self.open_delete(id, tx),
        }
    }

    /// Starts moving a card. `grab_offset_y` is the cursor y within the card.
    pub fn begin_reorder(&mut self, id: &str, grab_offset_y: f32) {
        let (pinned, unpinned) = sidebar::split(&self.servers);
        let Some(y) = sidebar::layout(&pinned, &unpinned, None).row_y(id) else {
            return;
        };
        let is_pinned = pinned.contains(&id);
        let group = if is_pinned { &pinned } else { &unpinned };
        let index = group.iter().position(|other| *other == id).unwrap_or(0);
        self.row_menu = None;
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
    }

    /// Follows the cursor, `pointer_y` being its y within the list content.
    pub fn reorder_move(&mut self, pointer_y: f32) {
        let Some(reorder) = &mut self.reorder else {
            return;
        };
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
        reorder.pointer_y = pointer_y;
    }

    /// Ends the drag. A drop moves the card to its target and saves; either
    /// way the card springs from where it was let go to its slot.
    pub fn finish_reorder(&mut self, drop: bool) {
        let Some(reorder) = self.reorder.take() else {
            return;
        };
        if drop {
            let (pinned, unpinned) = sidebar::split(&self.servers);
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
            self.drop_server(&reorder.id, reorder.target.pinned, before.as_deref());
        }
    }

    /// Development hook: shows a card dragged `dy` px from its slot and holds it.
    fn hold_reorder(&mut self, id: &str, dy: f32) {
        self.begin_reorder(id, sidebar::ROW_H / 2.);
        if let Some(reorder) = &mut self.reorder {
            reorder.held = true;
            let pointer = reorder.pointer_y + dy;
            self.reorder_move(pointer);
        }
    }

    /// Pins or unpins a server, moving it to the edge of the other group.
    pub fn toggle_pin(&mut self, id: &str) {
        let Some(pinned) = self
            .servers
            .iter()
            .find(|server| server.id == id)
            .map(|server| server.pinned)
        else {
            return;
        };
        self.reorder(|servers| config::set_pinned(servers, id, !pinned));
    }

    /// Drops a dragged server into a group, before `before` or at the group's end.
    pub fn drop_server(&mut self, id: &str, pinned: bool, before: Option<&str>) {
        self.reorder(|servers| config::move_server(servers, id, pinned, before));
    }

    fn reorder(&mut self, change: impl FnOnce(&mut Vec<Server>)) {
        let Some(dir) = self.dir.clone() else { return };
        if self.saving {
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
        self.inbox.spawn("save", move || Event::Reordered {
            result: config::save(&dir, servers.clone()),
            servers,
            previous,
        });
    }

    // ----- Dialogs -----

    pub fn editing(&mut self) -> Option<&mut Form> {
        match &mut self.dialog {
            Some(Dialog::Form(form)) if !self.saving => Some(form),
            _ => None,
        }
    }

    pub fn open_form(&mut self, id: Option<&str>, tx: &mut Tx) {
        if self.dir.is_none() || self.dialog.is_some() || self.saving {
            return;
        }
        let server = id.and_then(|id| self.servers.iter().find(|server| server.id == id));
        let form = Form::new(server, self.effective_socket(), self.dir.as_deref());
        self.show_form(form, tx);
    }

    /// Prefills the add-server form from a saved server without reusing its id.
    pub fn open_duplicate_form(&mut self, id: &str, tx: &mut Tx) {
        if self.dir.is_none() || self.dialog.is_some() || self.saving {
            return;
        }
        let Some(server) = self.servers.iter().find(|server| server.id == id) else {
            return;
        };
        let form = Form::duplicate(server, self.effective_socket(), self.dir.as_deref());
        self.show_form(form, tx);
    }

    fn show_form(&mut self, mut form: Form, tx: &mut Tx) {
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
        form.icon_picker = dev::form_icons();
        self.open_dialog(Dialog::Form(Box::new(form)), tx);
        self.refresh_keys(tx);
    }

    /// Asks the agent for its keys without blocking the interface. A newer
    /// request or a closed form makes the answer stale.
    pub fn refresh_keys(&mut self, tx: &mut Tx) {
        self.key_requests += 1;
        let request = self.key_requests;
        let client = self.client.clone();
        let global = self.settings.agent_socket.clone();
        let Some(form) = self.editing() else { return };
        let Some(socket) = form.begin_listing(request) else {
            return;
        };
        tx.wake_after(form::UNLOCK_HINT_AFTER + Duration::from_millis(100));
        self.inbox.spawn("keys", move || {
            let path = if socket.is_empty() {
                global.or_else(|| vela_core::bitwarden_agent_sockets().into_iter().next())
            } else {
                Some(PathBuf::from(socket))
            };
            let noted = path.as_ref().map(|path| {
                let bitwarden = vela_core::bitwarden_agent_sockets()
                    .iter()
                    .any(|known| known == path);
                (path.to_string_lossy().into_owned(), bitwarden)
            });
            let result = match (client, path) {
                (Some(client), Some(path)) => block_on(client.list_agent_keys(path)),
                _ => Err(AgentError::Unavailable),
            };
            Event::Keys {
                request,
                noted,
                result,
            }
        });
    }

    pub fn open_delete(&mut self, id: String, tx: &mut Tx) {
        if self.dialog.is_none() && !self.saving {
            self.open_dialog(Dialog::Delete(id), tx);
        }
    }

    pub fn open_dialog(&mut self, dialog: Dialog, tx: &mut Tx) {
        self.row_menu = None;
        self.edits_popover = false;
        let focus = match &dialog {
            Dialog::Form(_) => form::input_key(Field::Name),
            Dialog::Prompt(prompt) if prompt.input.is_some() => crate::dialogs::PROMPT_INPUT.into(),
            _ => crate::dialogs::CONFIRM.into(),
        };
        self.dialog = Some(dialog);
        tx.focus_when_shown(focus, false);
    }

    pub fn finish_dialog(&mut self, tx: &mut Tx) {
        self.dialog = None;
        self.show_next_prompt(tx);
    }

    pub(crate) fn show_next_prompt(&mut self, tx: &mut Tx) {
        if self.dialog.is_some() || self.mcp.is_open() {
            return;
        }
        while let Some(request) = self.prompts.pop_front() {
            if request.is_pending() {
                let input = match &request.kind {
                    askpass::Kind::HostKeyConfirm { .. } => None,
                    _ => Some(TextEdit::default()),
                };
                let rejected = matches!(request.kind, askpass::Kind::Password)
                    && self
                        .password_attempts
                        .get(&request.destination)
                        .is_some_and(|count| *count > 0);
                self.open_dialog(
                    Dialog::Prompt(Box::new(Prompt {
                        request,
                        input,
                        rejected,
                    })),
                    tx,
                );
                return;
            }
        }
    }

    pub fn cancel_dialog(&mut self, tx: &mut Tx) {
        if self.saving {
            return;
        }
        if let Some(Dialog::Prompt(prompt)) = &self.dialog
            && matches!(prompt.request.kind, askpass::Kind::Password)
        {
            let destination = prompt.request.destination.clone();
            self.password_attempts.remove(&destination);
        }
        self.finish_dialog(tx);
    }

    pub fn confirm_dialog(&mut self, tx: &mut Tx) {
        if self.saving {
            return;
        }
        match self.dialog.as_mut() {
            Some(Dialog::Prompt(_)) => {
                if let Some(Dialog::Prompt(prompt)) = self.dialog.take() {
                    let prompt = *prompt;
                    if matches!(prompt.request.kind, askpass::Kind::Password) {
                        *self
                            .password_attempts
                            .entry(prompt.request.destination.clone())
                            .or_insert(0) += 1;
                    }
                    let answer = prompt
                        .input
                        .map_or_else(|| "yes".into(), |input| input.text.clone());
                    prompt.request.respond(Some(answer));
                }
                self.finish_dialog(tx);
            }
            Some(Dialog::Form(form)) => {
                form.icon_picker = false;
                let submission = match form.validated() {
                    Ok(submission) => submission,
                    Err(Errors { fields, key }) => {
                        if let Some((field, _)) = fields.first() {
                            form.reveal_field(*field);
                            tx.focus_when_shown(form::input_key(*field), true);
                        } else {
                            tx.focus_when_shown("form/key-0", true);
                        }
                        form.errors = fields;
                        form.key_error = key;
                        return;
                    }
                };
                let id = form.id.clone();
                self.persist(Some((submission.server, submission.key)), id);
            }
            Some(Dialog::Delete(id)) => {
                let id = id.clone();
                self.persist(None, Some(id));
            }
            Some(Dialog::Update) => {
                self.finish_dialog(tx);
                self.install_update();
            }
            Some(Dialog::DeleteTheme(id)) => {
                let id = id.clone();
                self.remove_theme(id, tx);
            }
            Some(Dialog::Edit(_)) => self.confirm_edit(tx),
            Some(Dialog::EmptyEdits) => self.empty_edit_copies(tx),
            None => {}
        }
    }

    /// Servers saved before the global socket setting existed hold the
    /// detected socket themselves; they follow the setting from now on.
    fn migrate_default_socket(&mut self) {
        let Some(default) = self.effective_socket().map(Path::to_owned) else {
            return;
        };
        let Some(dir) = self.dir.clone() else { return };
        if !config::clear_default_sockets(&mut self.servers, &default) {
            return;
        }
        let servers = self.servers.clone();
        std::thread::spawn(move || {
            if let Err(error) = config::save(&dir, servers) {
                dev::log(format_args!("couldn't migrate servers.toml: {error}"));
            }
        });
    }

    fn persist(&mut self, input: Option<(Server, Option<AgentKey>)>, existing: Option<String>) {
        let Some(dir) = self.dir.clone() else { return };
        // An open edit uploads to the server it came from.
        if let Some(id) = &existing
            && self.edits.has_server(id)
            && !self
                .servers
                .iter()
                .find(|old| &old.id == id)
                .zip(input.as_ref())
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
            return;
        }
        let mut servers = self.servers.clone();
        self.saving = true;
        self.inbox.spawn("persist", move || {
            Event::Saved((|| {
                let mut server = None;
                if let Some((mut new, key)) = input {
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
                Ok((servers, server, existing))
            })())
        });
    }

    fn saved(
        &mut self,
        result: std::io::Result<(Vec<Server>, Option<Server>, Option<String>)>,
        tx: &mut Tx,
    ) {
        self.saving = false;
        let (servers, server, existing) = match result {
            Ok(saved) => saved,
            Err(_) => {
                let message = "Couldn't save servers.toml.";
                if let Some(form) = self.editing() {
                    form.message = Some(message);
                } else {
                    self.config_error = Some(message);
                    self.finish_dialog(tx);
                }
                return;
            }
        };
        if let Some(id) = &existing {
            let original = self.servers.iter().find(|entry| &entry.id == id);
            let keep_session = original.zip(server.as_ref()).is_some_and(|(old, new)| {
                old.host == new.host
                    && old.port == new.port
                    && old.user == new.user
                    && old.auth == new.auth
                    && old.initial_remote_path == new.initial_remote_path
            });
            if !keep_session {
                self.disconnect(id);
            }
            if server.is_none() || matches!(self.connections.get(id), Some(Connection::Error(_))) {
                self.connections.remove(id);
            }
            self.warnings.remove(id);
        }
        self.config_error = None;
        self.servers = servers;
        // A new server is selected. An edited one, or the removal of another
        // one, leaves the selection alone.
        let selected = match (&server, &existing) {
            (Some(new), None) => Some(new.id.clone()),
            _ => self
                .selected_server()
                .or_else(|| self.servers.first())
                .map(|server| server.id.clone()),
        };
        if selected != self.selected || existing == self.selected {
            self.show_stderr = false;
        }
        self.selected = selected;
        self.finish_dialog(tx);
        if let Some(server) = server.filter(|server| matches!(server.auth, Auth::Agent { .. }))
            && let Some(client) = self.client.clone()
        {
            let mut spec = self.spec_for(&server);
            self.inbox.spawn("identities", move || {
                let socket = redetect_socket(&mut spec);
                dev::isolate_known_hosts(&mut spec);
                Event::Warning {
                    warning: identity_warning(&client, spec),
                    server,
                    socket,
                }
            });
        }
    }

    // ----- Updates -----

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
        if let Some(version) = dev::update_version().filter(|version| !version.is_empty()) {
            config.current_version = version;
        }
        config
    }

    pub fn check_for_updates(&mut self, _: &mut Tx) {
        if !matches!(self.update_state, UpdateState::Idle) {
            return;
        }
        self.recheck_for_updates();
    }

    /// Settings → Updates → Check Now: one check at a time, and none during an
    /// install.
    pub fn check_now(&mut self) {
        if !self.updating() {
            self.recheck_for_updates();
        }
    }

    /// Whether a check or an install is under way.
    pub fn updating(&self) -> bool {
        matches!(
            self.update_state,
            UpdateState::Checking | UpdateState::Installing { .. }
        )
    }

    /// Checks again whatever the state, unless an install is running: the
    /// channel changed. An earlier check's answer is dropped.
    pub fn recheck_for_updates(&mut self) {
        if matches!(self.update_state, UpdateState::Installing { .. }) {
            return;
        }
        self.update_checks += 1;
        let check = self.update_checks;
        self.update_state = UpdateState::Checking;
        let config = self.updater_config();
        self.inbox.spawn("update-check", move || {
            Event::UpdateChecked(
                check,
                vela_core::updater::check(&config).map_err(|error| error.to_string()),
            )
        });
    }

    pub fn confirm_update(&mut self, tx: &mut Tx) {
        if matches!(self.update_state, UpdateState::Available { .. })
            && self.dialog.is_none()
            && !self.saving
        {
            self.open_dialog(Dialog::Update, tx);
        }
    }

    /// Downloads, verifies and installs the offered release on its own
    /// threads, then restarts into it.
    fn install_update(&mut self) {
        let UpdateState::Available { release, .. } = &self.update_state else {
            return;
        };
        let release = release.clone();
        let target = match InstallTarget::detect_current() {
            Ok(target) => target,
            Err(error) => {
                self.update_state = UpdateState::Available {
                    release,
                    error: Some(error.to_string()),
                };
                return;
            }
        };
        self.update_state = UpdateState::Installing {
            release: release.clone(),
            progress: 0.03,
        };
        let config = self.updater_config();
        let include_prereleases = config.include_prereleases;
        let handle = vela_core::updater::spawn_install(config, release, target);
        self.inbox.spawn_with("update-install", move |inbox| {
            while let Some(event) = block_on(handle.next()) {
                match event {
                    InstallEvent::Progress(progress) => {
                        inbox.push(Event::UpdateProgress(progress.fraction));
                    }
                    InstallEvent::Finished(result) => {
                        inbox.push(Event::UpdateInstalled {
                            include_prereleases,
                            result: result
                                .map(|outcome| outcome.relaunch)
                                .map_err(|error| error.to_string()),
                        });
                        return;
                    }
                }
            }
        });
    }

    fn set_update_progress(&mut self, value: f32) {
        if let UpdateState::Installing { progress, .. } = &mut self.update_state {
            *progress = value.clamp(0., 1.);
        }
    }

    fn update_installed(
        &mut self,
        include_prereleases: bool,
        result: Result<RelaunchTarget, String>,
    ) {
        match result {
            Ok(target) => {
                self.set_update_progress(1.);
                self.inbox.spawn("update-restart", move || {
                    std::thread::sleep(Duration::from_millis(120));
                    Event::Restart(target)
                });
            }
            Err(error) => {
                dev::log(format_args!("update: {error}"));
                let UpdateState::Installing { release, .. } = &self.update_state else {
                    return;
                };
                let release = release.clone();
                // The channel changed meanwhile: the offer may not hold.
                if self.settings.include_prereleases != include_prereleases {
                    self.update_state = UpdateState::Idle;
                    self.recheck_for_updates();
                    return;
                }
                self.update_state = UpdateState::Available {
                    release,
                    error: Some(error),
                };
            }
        }
    }

    /// Leaves the workspace with nothing open and hands what has to end off
    /// the UI thread to [`Self::take_shutdown`]. Later calls do nothing.
    pub fn begin_quit(&mut self) {
        if self.quitting {
            return;
        }
        self.quitting = true;
        self.dialog = None;
        self.prompts.clear();
        let mcp = self.mcp_live.stop();
        let terminals = self
            .connections
            .values_mut()
            .filter_map(|connection| match connection {
                Connection::Connected { terminals, .. } => Some(terminals),
                _ => None,
            })
            .flat_map(|terminals| terminals.tabs.iter_mut())
            .filter_map(|pane| pane.close())
            .collect();
        self.connections.clear();
        self.files_quit();
        self.shutdown = Some(Shutdown {
            mcp,
            terminals,
            client: self.client.clone(),
        });
    }

    pub fn take_shutdown(&mut self) -> Option<Shutdown> {
        self.shutdown.take()
    }

    /// Closes every terminal and connection, then starts the installed binary
    /// and quits.
    fn request_restart(&mut self, target: RelaunchTarget) {
        if self.quitting {
            return;
        }
        self.begin_quit();
        let shutdown = self.take_shutdown();
        self.inbox.spawn("shutdown", move || {
            if let Some(shutdown) = shutdown {
                shutdown.wait();
            }
            Event::Relaunch(target)
        });
    }

    fn relaunch(&mut self, target: &RelaunchTarget, tx: &mut Tx) {
        if let Err(error) = vela_core::updater::relaunch(target) {
            eprintln!("Vela: couldn't restart after updating: {error}");
        }
        tx.quit();
    }

    // ----- Keys -----

    /// Escape outside dialogs: closes the denial reason, ends a drag, then
    /// closes the row menu and the Edits and Agents popovers.
    pub fn escape(&mut self, tx: &mut Tx) -> bool {
        if self.close_mcp_denial(tx) {
            return true;
        }
        if self.reorder.is_some() {
            self.finish_reorder(false);
            return true;
        }
        if self.row_menu.is_some() {
            self.dismiss_row_menu();
            return true;
        }
        let edits = std::mem::take(&mut self.edits_popover);
        self.dismiss_mcp_activity() || edits
    }
}
