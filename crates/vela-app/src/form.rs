//! The server form (new, edit, duplicate): every field, the agent key picker, a
//! key file, password mode, Advanced Options and validation, plus the sidebar
//! icon picker.

use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use rune::{
    Align, Color, El, FileDialogOptions, Key, Side, TextEdit, Transition, Tx, col, row, text,
};
use vela_core::{
    Auth,
    agent::{AgentError, AgentKey, read_public_key},
    config::Server,
};

use crate::{
    App,
    components::{
        button::{self, ButtonStyle, Variant, icon_button},
        dropdown, motion,
        radio::radio_dot,
        segmented::segmented,
        status_dot::status_dot,
        text_input::{self, Edits as _},
    },
    icons::{IconName, sized},
    server_icons,
    theme::{Theme, type_},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Field {
    Name,
    Host,
    Port,
    User,
    Socket,
    RemotePath,
}

const FIELDS: [(Field, &str, &str); 6] = [
    (Field::Name, "Name (optional)", "Same as Host"),
    (Field::Host, "Host", "server.example.com"),
    (Field::Port, "Port", "22"),
    (Field::User, "Username", ""),
    (Field::Socket, "Agent Socket", ""),
    (
        Field::RemotePath,
        "Starting Folder",
        "Home folder on the server",
    ),
];

type FieldError = (Field, &'static str);

const NO_KEY: &str = "Choose a key";
const INVALID_FILE: &str = "This file isn't a valid public key.";
pub const UNLOCK_HINT_AFTER: Duration = Duration::from_secs(2);

/// The key chosen for agent authentication.
#[derive(Clone, Debug, PartialEq)]
pub enum Identity {
    None,
    /// A key listed by the agent. It is written to `keys/` when the form is saved.
    Agent(AgentKey),
    /// The key file already stored in `keys/` for the server being edited.
    Stored(PathBuf),
    /// A public key file chosen by the user. `key` is `None` when it cannot be
    /// parsed. `chosen` is false for the path a server already had.
    File {
        path: PathBuf,
        key: Option<AgentKey>,
        chosen: bool,
    },
}

pub enum Keys {
    Loading(Instant),
    Ready(Vec<AgentKey>),
    Failed(AgentError),
}

/// A validated form. `key` is the agent key to store in `keys/` before saving.
#[derive(Debug)]
pub struct Submission {
    pub server: Server,
    pub key: Option<AgentKey>,
}

#[derive(Debug)]
pub struct Errors {
    pub fields: Vec<FieldError>,
    pub key: Option<&'static str>,
}

pub struct Form {
    pub id: Option<String>,
    pub inputs: [TextEdit; FIELDS.len()],
    pub agent: bool,
    /// What a server added from the user's SSH configuration signs in with, and
    /// whether that is chosen. `agent` is false meanwhile.
    ssh_config: Option<Auth>,
    pub use_config: bool,
    pub errors: Vec<FieldError>,
    pub key_error: Option<&'static str>,
    pub message: Option<&'static str>,
    pub identity: Identity,
    /// The server's key file inside `keys/`, as read when the form opened.
    existing: Option<(PathBuf, AgentKey)>,
    pub keys: Keys,
    request: u64,
    listed_socket: String,
    effective_socket: String,
    /// "Bitwarden" or "SSH Agent", from the socket last listed.
    agent_name: &'static str,
    pub advanced: bool,
    preselect: Option<String>,
    socket_placeholder: String,
    /// The sidebar icon id shown in the picker button.
    pub icon: &'static str,
    pub icon_picker: bool,
    /// The input holding focus, for its accent border (see
    /// `components::text_input`).
    pub focused: Option<usize>,
}

pub fn input_key(field: Field) -> String {
    format!("form/{}", FIELDS[field as usize].1)
}

pub const ICON_BUTTON: &str = "form/icon";
const ICON_PICKER: &str = "form/icon-picker";
const KEY_LIST: &str = "form/keys";

impl Form {
    pub fn new(
        server: Option<&Server>,
        effective_socket: Option<&Path>,
        config_dir: Option<&Path>,
    ) -> Self {
        Self::build(server, false, effective_socket, config_dir)
    }

    /// Opens the add-server form prefilled from `server`, but with no id and a
    /// suffixed name, so saving appends an independent copy.
    pub fn duplicate(
        server: &Server,
        effective_socket: Option<&Path>,
        config_dir: Option<&Path>,
    ) -> Self {
        Self::build(Some(server), true, effective_socket, config_dir)
    }

    fn build(
        server: Option<&Server>,
        duplicate: bool,
        effective_socket: Option<&Path>,
        config_dir: Option<&Path>,
    ) -> Self {
        let mut values: [String; FIELDS.len()] = Default::default();
        values[Field::Port as usize] = "22".into();
        let mut agent = true;
        let mut ssh_config = None;
        let mut identity = Identity::None;
        let mut existing = None;
        if let Some(server) = server {
            values[Field::Name as usize] = if duplicate {
                format!("{} duplicate", server.display_name())
            } else {
                server.name.clone()
            };
            values[Field::Host as usize] = server.host.clone();
            values[Field::Port as usize] = server.port.to_string();
            values[Field::User as usize] = server.user.clone();
            values[Field::RemotePath as usize] = server
                .initial_remote_path
                .as_deref()
                .and_then(|path| path.to_str())
                .unwrap_or_default()
                .to_owned();
            match &server.auth {
                Auth::Agent {
                    identity_pub,
                    agent_socket,
                } => {
                    values[Field::Socket as usize] = agent_socket
                        .as_deref()
                        .and_then(|path| path.to_str())
                        .unwrap_or_default()
                        .to_owned();
                    let key = read_public_key(identity_pub).ok();
                    let stored =
                        config_dir.is_some_and(|dir| identity_pub.starts_with(dir.join("keys")));
                    identity = match key {
                        Some(key) if stored => {
                            existing = Some((identity_pub.clone(), key));
                            Identity::Stored(identity_pub.clone())
                        }
                        key => Identity::File {
                            path: identity_pub.clone(),
                            key,
                            chosen: false,
                        },
                    };
                }
                Auth::Password => agent = false,
                Auth::SshConfig { .. } => {
                    agent = false;
                    ssh_config = Some(server.auth.clone());
                }
            }
        }
        let advanced = server.is_some_and(|server| {
            server.initial_remote_path.is_some()
                || matches!(
                    &server.auth,
                    Auth::Agent {
                        agent_socket: Some(_),
                        ..
                    }
                )
        });
        let socket_placeholder = effective_socket
            .map(|path| vela_core::path::abbreviate_path(path, 40))
            .unwrap_or_else(|| "No SSH agent found".to_owned());
        Self {
            id: if duplicate {
                None
            } else {
                server.map(|server| server.id.clone())
            },
            inputs: values.map(TextEdit::new),
            agent,
            use_config: ssh_config.is_some(),
            ssh_config,
            errors: Vec::new(),
            key_error: None,
            message: None,
            identity,
            existing,
            keys: Keys::Loading(Instant::now()),
            request: 0,
            listed_socket: String::new(),
            effective_socket: String::new(),
            agent_name: "SSH Agent",
            advanced,
            preselect: None,
            socket_placeholder,
            icon: server_icons::resolve(server.and_then(|server| server.icon.as_deref())),
            icon_picker: false,
            focused: None,
        }
    }

    pub fn value(&self, field: Field) -> &str {
        &self.inputs[field as usize].text
    }

    pub fn validated(&self) -> Result<Submission, Errors> {
        validate(
            self.inputs.each_ref().map(|input| input.text.as_str()),
            self.agent,
            &self.identity,
        )
        .map(|mut submission| {
            submission.server.icon = server_icons::stored(self.icon);
            if self.use_config
                && let Some(auth) = &self.ssh_config
            {
                submission.server.auth = auth.clone();
            }
            submission
        })
    }

    fn socket(&self) -> String {
        self.value(Field::Socket).trim().to_owned()
    }

    /// Starts a listing for `request` and returns the socket to ask. The list
    /// stays live in file mode so an agent row can switch back to it.
    pub fn begin_listing(&mut self, request: u64) -> Option<String> {
        if !self.agent {
            return None;
        }
        self.request = request;
        self.keys = Keys::Loading(Instant::now());
        self.listed_socket = self.socket();
        Some(self.listed_socket.clone())
    }

    /// Records the socket actually used, so the header can name the agent.
    /// `bitwarden` says whether the socket is a Bitwarden one, found off the
    /// UI thread.
    pub fn note_socket(&mut self, socket: &str, bitwarden: bool) {
        self.effective_socket = socket.to_owned();
        self.agent_name = if bitwarden { "Bitwarden" } else { "SSH Agent" };
    }

    /// Whether the Socket field now differs from the one last listed.
    pub fn socket_changed(&self) -> bool {
        self.agent && self.socket() != self.listed_socket
    }

    /// Applies a listing unless a newer one was started since.
    pub fn finish_listing(&mut self, request: u64, result: Result<Vec<AgentKey>, AgentError>) {
        if request != self.request {
            return;
        }
        self.keys = match result {
            Ok(keys) => {
                if let (Identity::Stored(_), Some((_, stored))) = (&self.identity, &self.existing)
                    && let Some(listed) = keys
                        .iter()
                        .find(|key| key.fingerprint() == stored.fingerprint())
                {
                    self.identity = Identity::Agent(listed.clone());
                }
                Keys::Ready(keys)
            }
            Err(error) => Keys::Failed(error),
        };
        if let Some(comment) = self.preselect.take() {
            let rows = self.rows();
            if let Some(index) = rows.iter().position(|row| row.key.comment == comment) {
                self.pick_row(index);
            }
        }
    }

    pub fn pick_file(&mut self, path: PathBuf) {
        let key = read_public_key(&path).ok();
        self.identity = Identity::File {
            path,
            key,
            chosen: true,
        };
        self.key_error = None;
        self.message = None;
    }

    pub fn preselect(&mut self, comment: String) {
        self.preselect = Some(comment);
    }

    pub fn set_agent(&mut self, agent: bool) {
        self.agent = agent;
    }

    pub fn toggle_advanced(&mut self) {
        self.advanced = !self.advanced;
    }

    /// Opens the advanced block so a field with an error can be focused.
    pub fn reveal_field(&mut self, field: Field) {
        if matches!(field, Field::Socket | Field::RemotePath) {
            self.advanced = true;
        }
    }

    fn agent_name(&self) -> &'static str {
        self.agent_name
    }

    fn status(&self, t: &Theme) -> (&'static str, Color) {
        match &self.keys {
            Keys::Loading(_) => ("checking…", t.secondary_text),
            Keys::Ready(keys) if keys.is_empty() => ("locked", t.warning),
            Keys::Ready(_) => ("available", t.success),
            Keys::Failed(error) => match error {
                AgentError::Unavailable => ("not found", t.secondary_text),
                AgentError::Refused | AgentError::Timeout => ("locked", t.warning),
                AgentError::Protocol(_) => ("error", t.danger),
            },
        }
    }

    /// Key rows in display order. The server's stored key comes first when the
    /// agent does not list it.
    pub fn rows(&self) -> Vec<Row> {
        let listed: &[AgentKey] = match &self.keys {
            Keys::Ready(keys) => keys,
            Keys::Failed(_) => &[],
            Keys::Loading(_) => return Vec::new(),
        };
        let mut rows = Vec::new();
        if let Some((path, key)) = &self.existing
            && !listed
                .iter()
                .any(|listed| listed.fingerprint() == key.fingerprint())
        {
            rows.push(Row {
                pick: Identity::Stored(path.clone()),
                key: key.clone(),
                note: Some("Currently unavailable in Bitwarden"),
            });
        }
        rows.extend(listed.iter().map(|key| Row {
            pick: Identity::Agent(key.clone()),
            key: key.clone(),
            note: None,
        }));
        rows
    }

    pub fn pick_row(&mut self, row: usize) -> bool {
        let rows = self.rows();
        if let Some(row_data) = rows.get(row) {
            self.identity = row_data.pick.clone();
            self.key_error = None;
            true
        } else {
            false
        }
    }

    pub fn selected_row(&self, rows: &[Row]) -> Option<usize> {
        rows.iter()
            .position(|row| match (&self.identity, &row.pick) {
                (Identity::Agent(chosen), Identity::Agent(key)) => {
                    chosen.fingerprint() == key.fingerprint()
                }
                (Identity::Stored(chosen), Identity::Stored(path)) => chosen == path,
                _ => false,
            })
    }

    /// Whether the unlock hint shows: the agent has been quiet for 2 s.
    pub fn unlock_hint(&self) -> bool {
        matches!(self.keys, Keys::Loading(since) if since.elapsed() >= UNLOCK_HINT_AFTER)
    }
}

pub struct Row {
    pick: Identity,
    pub key: AgentKey,
    note: Option<&'static str>,
}

/// The row an arrow key moves to. Without a selection, Down picks the first row
/// and Up the last. The selection stops at either end.
pub fn step_row(len: usize, selected: Option<usize>, step: isize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    Some(match selected {
        None if step > 0 => 0,
        None => len - 1,
        Some(index) => index.saturating_add_signed(step).min(len - 1),
    })
}

/// `SHA256:abcd…wxyz` becomes `…wxyz`: only the last four hash characters.
fn short_fingerprint(fingerprint: &str) -> String {
    let hash = fingerprint
        .split_once(':')
        .map_or(fingerprint, |(_, hash)| hash);
    let tail: String = hash
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("…{tail}")
}

/// The type and short fingerprint shown on a key row.
fn key_detail_text(key_type: &str, fingerprint: &str) -> String {
    let family = key_type.strip_prefix("ssh-").unwrap_or(key_type);
    format!("{family} · {}", short_fingerprint(fingerprint))
}

pub fn validate(
    values: [&str; FIELDS.len()],
    agent: bool,
    identity: &Identity,
) -> Result<Submission, Errors> {
    let [name, host, port, user, socket, path] = values.map(str::trim);
    let mut fields = Vec::new();
    if host.is_empty()
        || host.starts_with('-')
        || host.contains(|c: char| c.is_whitespace() || c.is_control() || matches!(c, '@' | '/'))
    {
        fields.push((Field::Host, "Enter a hostname or IP address."));
    }
    let valid_port = port.bytes().all(|byte| byte.is_ascii_digit());
    let port = port
        .parse::<u16>()
        .ok()
        .filter(|port| valid_port && *port > 0);
    if port.is_none() {
        fields.push((Field::Port, "Enter a number from 1 to 65535."));
    }
    if user.is_empty() || user.contains(|c: char| c.is_whitespace() || c.is_control() || c == '@') {
        fields.push((Field::User, "Enter a valid username."));
    }
    // The agent key's file is only known once it is stored, so it stays empty.
    let (identity_pub, key) = match (agent, identity) {
        (false, _) => (PathBuf::new(), None),
        (true, Identity::None) => (PathBuf::new(), Some(Err(NO_KEY))),
        (true, Identity::Agent(key)) => (PathBuf::new(), Some(Ok(key.clone()))),
        (true, Identity::Stored(path)) => (path.clone(), None),
        (
            true,
            Identity::File {
                key: None,
                chosen: true,
                ..
            },
        ) => (PathBuf::new(), Some(Err(INVALID_FILE))),
        (true, Identity::File { path, .. }) => (path.clone(), None),
    };
    let key_error = key.as_ref().and_then(|key| key.as_ref().err().copied());
    if !fields.is_empty() || key_error.is_some() {
        return Err(Errors {
            fields,
            key: key_error,
        });
    }

    let optional_path = |value: &str| (!value.is_empty()).then(|| PathBuf::from(value));
    Ok(Submission {
        server: Server {
            id: String::new(),
            name: name.into(),
            host: host.into(),
            port: port.expect("port was validated"),
            user: user.into(),
            auth: if agent {
                Auth::Agent {
                    identity_pub,
                    agent_socket: optional_path(socket),
                }
            } else {
                Auth::Password
            },
            initial_remote_path: optional_path(path),
            pinned: false,
            icon: None,
        },
        key: key.and_then(Result::ok),
    })
}

// ----- View -----

fn form_mut(s: &mut App) -> Option<&mut Form> {
    s.ws.editing()
}

/// Parts come and go with the authentication, Advanced Options and errors.
/// Every one has a key, so the rest keep their identity, focus and text, and
/// what goes leaves at once instead of fading where another part now is.
pub fn view(form: &Form, t: &Theme) -> El {
    let mut fields = col().key("form").gap(8.).child_exit(Transition::none());
    fields = fields
        .child(
            row()
                .key("form/identity")
                .gap(8.)
                .items_start()
                .child(icon_field(form, t))
                .child(field(form, Field::Name, t).grow(1.).shrink()),
        )
        .child(
            row()
                .key("form/address")
                .gap(8.)
                .items_start()
                .child(field(form, Field::Host, t).grow(1.).shrink())
                .child(field(form, Field::Port, t).w(76.)),
        )
        .child(field(form, Field::User, t))
        .child(auth(form, t));
    if form.agent {
        fields = fields.child(key_section(form, t));
    }
    fields = fields.child(advanced_options(form, t));
    if let Some(message) = form.message {
        fields = fields.child(
            text(message)
                .key("form/message")
                .font(type_::BODY)
                .color(t.danger),
        );
    }
    fields
}

pub fn error_text(message: &str, t: &Theme) -> El {
    text(message).font(type_::META).color(t.danger)
}

fn label_text(label: &str, t: &Theme) -> El {
    text(label).font(type_::BODY_MEDIUM).color(t.text)
}

fn field(form: &Form, field: Field, t: &Theme) -> El {
    let (_, label, placeholder) = FIELDS[field as usize];
    let placeholder = if field == Field::Socket {
        form.socket_placeholder.as_str()
    } else {
        placeholder
    };
    let heading = if field == Field::Name {
        row()
            .items_center()
            .gap(4.)
            .child(label_text("Name", t))
            .child(text("(optional)").font(type_::BODY).color(t.secondary_text))
    } else {
        label_text(label, t)
    };
    let error = form.errors.iter().find(|(key, _)| *key == field);
    let index = field as usize;
    let input = text_input::field(
        input_key(field),
        label,
        &form.inputs[index],
        placeholder,
        error.is_some(),
        form.focused == Some(index),
        t,
    )
    .w_full()
    .edits(move |s: &mut App| form_mut(s).map(|form| &mut form.inputs[index]))
    .on_submit(|s: &mut App, tx: &mut Tx| s.ws.confirm_dialog(tx))
    .on_focus_change(move |s: &mut App, focused, tx: &mut Tx| {
        let Some(form) = form_mut(s) else { return };
        if focused {
            form.focused = Some(index);
        } else if form.focused == Some(index) {
            form.focused = None;
        }
        if field == Field::Socket && !focused && form.socket_changed() {
            s.ws.refresh_keys(tx);
        }
    });
    col()
        .key(format!("form/field-{index}"))
        .gap(4.)
        .child_exit(Transition::none())
        .child(heading)
        .child(input)
        .children(error.map(|(_, message)| error_text(message, t).key("error")))
}

/// The icon picker trigger: a 30 px square in the same row as Name, with the
/// chosen icon and a chevron hint, opening a 6×2 grid below it.
fn icon_field(form: &Form, t: &Theme) -> El {
    let trigger = row()
        .key(ICON_BUTTON)
        .role("button")
        .label(format!("Icon: {}", server_icons::name(Some(form.icon))))
        .focusable(true)
        .h(30.)
        .px(7.)
        .gap(4.)
        .items_center()
        .radius(6.)
        .help("Sidebar Icon");
    let trigger = button::pill(trigger, form.icon_picker, t)
        .child(server_icons::view(Some(form.icon), 16.).color(t.text))
        .child(sized(IconName::ChevronDown, 12.).color(t.secondary_text))
        .on_press(|s: &mut App, tx: &mut Tx| {
            if let Some(form) = s.ws.editing() {
                form.icon_picker = !form.icon_picker;
                if form.icon_picker {
                    let key = icon_cell_key(form.icon);
                    tx.focus_when_shown(key, false);
                }
            }
        })
        .on_key(|s: &mut App, event, tx: &mut Tx| {
            if matches!(event.key, Key::Down)
                && let Some(form) = s.ws.editing()
            {
                form.icon_picker = true;
                tx.focus_when_shown(icon_cell_key(form.icon), true);
                return true;
            }
            false
        });
    col()
        .key("form/icon-field")
        .gap(4.)
        .child(label_text("Icon", t))
        .child(trigger)
}

fn icon_cell_key(id: &str) -> String {
    format!("{ICON_PICKER}/{id}")
}

pub const ICON_COLUMNS: usize = 6;

/// The index an arrow key moves to in the icon grid, without wrapping.
pub fn step_icon(index: usize, key: &Key) -> Option<usize> {
    let len = server_icons::ALL.len();
    let next = match key {
        Key::Left => index.checked_sub(1)?,
        Key::Right => index + 1,
        Key::Up => index.checked_sub(ICON_COLUMNS)?,
        Key::Down => index + ICON_COLUMNS,
        Key::Home => 0,
        Key::End => len - 1,
        _ => return None,
    };
    (next < len).then_some(next)
}

/// The open icon grid, anchored under its trigger. Each cell names its icon
/// in a tooltip; the chosen one has the selection fill and an accent border.
pub fn icon_picker(form: &Form, t: &Theme) -> Option<El> {
    if !form.icon_picker {
        return None;
    }
    let cells = |range: std::ops::Range<usize>| {
        row()
            .gap(2.)
            .children(server_icons::ALL[range].iter().map(|(id, name, glyph)| {
                let selected = *id == form.icon;
                let id: &'static str = id;
                let cell = row()
                    .key(icon_cell_key(id))
                    .role("radio")
                    .label(*name)
                    .checked(selected)
                    .focusable(true)
                    .size(32., 32.)
                    .items_center()
                    .justify_center()
                    .radius(6.)
                    .border(1., Color::TRANSPARENT)
                    .help(*name);
                let cell = if selected {
                    button::focus(button::raised(cell, t), t)
                } else {
                    button::ghost(cell, t)
                }
                .child(rune::icon(glyph, 16.).color(if selected {
                    t.text
                } else {
                    t.secondary_text
                }))
                .on_press(move |s: &mut App, tx: &mut Tx| {
                    if let Some(form) = s.ws.editing() {
                        form.icon = id;
                        form.icon_picker = false;
                        tx.focus(ICON_BUTTON, false);
                    }
                })
                .on_key(move |s: &mut App, event, tx: &mut Tx| {
                    let index = server_icons::ALL
                        .iter()
                        .position(|(known, ..)| *known == id)
                        .unwrap_or(0);
                    if let Some(next) = step_icon(index, &event.key) {
                        tx.focus(icon_cell_key(server_icons::ALL[next].0), true);
                        return true;
                    }
                    if matches!(event.key, Key::Escape) {
                        if let Some(form) = s.ws.editing() {
                            form.icon_picker = false;
                        }
                        tx.focus(ICON_BUTTON, true);
                        return true;
                    }
                    false
                });
                if selected {
                    cell.fill(t.selection)
                } else {
                    cell.hover_fill(t.hover)
                }
            }))
    };
    let len = server_icons::ALL.len();
    Some(
        motion::pop(
            dropdown::panel(ICON_PICKER, t)
                .role("radiogroup")
                .label("Sidebar Icon")
                .anchored(ICON_BUTTON, Side::Bottom, Align::Start, dropdown::GAP)
                .padding(4.)
                .gap(2.)
                .min_w(0.)
                .modal_tx(true, |s: &mut App, tx: &mut Tx| {
                    if let Some(form) = s.ws.editing() {
                        form.icon_picker = false;
                    }
                    tx.focus(ICON_BUTTON, false);
                })
                .child(cells(0..ICON_COLUMNS))
                .child(cells(ICON_COLUMNS..len)),
            -4.,
            t.still,
        )
        .key(format!("{ICON_PICKER}/appear")),
    )
}

fn icon_label(name: IconName, label: &str, t: &Theme) -> El {
    row()
        .items_center()
        .gap(6.)
        .child(sized(name, 14.).color(t.text))
        .child(label_text(label, t))
}

fn auth(form: &Form, t: &Theme) -> El {
    const MODES: [(&str, Option<&str>); 3] =
        [("SSH Key", None), ("Password", None), ("SSH Config", None)];
    let modes = &MODES[..2 + usize::from(form.ssh_config.is_some())];
    let selected = match (form.agent, form.use_config) {
        (true, _) => 0,
        (_, false) => 1,
        (_, true) => 2,
    };
    col()
        .key("form/authentication")
        .items_start()
        .gap(8.)
        .child(icon_label(IconName::Lock, "Authentication", t))
        .child(segmented(
            "form-auth",
            "Authentication",
            modes,
            Some(selected),
            t,
            |s: &mut App, index, tx: &mut Tx| {
                let agent = index == 0;
                let Some(form) = s.ws.editing() else { return };
                let changed = form.agent != agent;
                form.agent = agent;
                form.use_config = index == 2;
                if changed && agent {
                    s.ws.refresh_keys(tx);
                }
            },
        ))
}

fn advanced_options(form: &Form, t: &Theme) -> El {
    let open = form.advanced;
    let mut block = col()
        .key("form/advanced-options")
        .gap(8.)
        .child_exit(Transition::none())
        .child(
            row()
                .key("form/advanced")
                .role("button")
                .label("Advanced Options")
                .checked(open)
                .focusable(true)
                .self_start()
                .h(24.)
                .gap(4.)
                .items_center()
                .radius(4.)
                .border(1., Color::TRANSPARENT)
                .button_focus(t)
                .hover_group()
                .child(motion::chevron(
                    sized(IconName::ChevronRight, 14.).color(t.secondary_text),
                    open,
                ))
                .child(
                    text("Advanced Options")
                        .font(type_::BODY)
                        .color(t.secondary_text)
                        .group_color(t.text)
                        .a11y_hidden(),
                )
                .on_press(|s: &mut App| {
                    if let Some(form) = s.ws.editing() {
                        form.toggle_advanced();
                    }
                }),
        );
    if open {
        block = block.child(field(form, Field::RemotePath, t));
        if form.agent {
            block = block.child(field(form, Field::Socket, t));
        }
    }
    block
}

fn key_section(form: &Form, t: &Theme) -> El {
    let (word, color) = form.status(t);
    let loading = matches!(form.keys, Keys::Loading(_));
    let header = row()
        .key("form/agent-header")
        .items_center()
        .justify_between()
        .gap(8.)
        .px(10.)
        .py(7.)
        .border_sides([0., 0., 1., 0.], t.border)
        .child(
            row()
                .items_center()
                .gap(4.)
                .child_exit(Transition::none())
                .child(
                    text(form.agent_name())
                        .key("form/agent-name")
                        .font(type_::META)
                        .color(t.secondary_text),
                )
                .child(if loading {
                    motion::spin(sized(IconName::Spinner, 12.).color(t.secondary_text))
                        .key("form/agent-spinner")
                } else {
                    status_dot(color, false).key("form/agent-dot")
                })
                .child(
                    text(word)
                        .key("form/agent-status")
                        .font(type_::META)
                        .color(color),
                ),
        )
        .child(
            icon_button(
                "form/refresh-keys",
                "Check Again",
                IconName::Refresh,
                Variant::Secondary,
                t,
            )
            .help("Check Again")
            .size(22., 22.)
            .px(0.)
            .on_press(|s: &mut App, tx: &mut Tx| s.ws.refresh_keys(tx)),
        );

    let rows = form.rows();
    let selected = form.selected_row(&rows);
    let count = rows.len();
    let list = col()
        .key(KEY_LIST)
        .child_exit(Transition::none())
        .role("listbox")
        .label("Bitwarden Keys")
        .max_h(170.)
        .min_h(0.)
        .scroll(rune::ScrollSpec::default())
        .on_key(move |s: &mut App, event, tx: &mut Tx| {
            let step = match event.key {
                Key::Down => 1,
                Key::Up => -1,
                _ => return false,
            };
            if let Some(form) = s.ws.editing() {
                let rows = form.rows();
                if let Some(next) = step_row(rows.len(), form.selected_row(&rows), step)
                    && form.pick_row(next)
                {
                    tx.focus(key_row_key(next), true);
                }
            }
            let _ = count;
            true
        })
        .children(
            rows.iter()
                .enumerate()
                .map(|(index, row)| key_row(row, index, selected == Some(index), t)),
        );

    let last = match &form.identity {
        Identity::File { path, key, .. } => file_row(path, key.as_ref(), t),
        _ => row()
            .key("form/from-file")
            .role("button")
            .label("Use a Key File…")
            .focusable(true)
            .items_center()
            .gap(8.)
            .px(10.)
            .py(7.)
            .border_sides([1., 0., 0., 0.], t.border)
            .hover_fill(t.hover)
            .focus_fill(t.hover)
            .no_focus_ring()
            .child(sized(IconName::Plus, 14.).color(t.accent))
            .child(
                text("Use a Key File…")
                    .font(type_::BODY)
                    .color(t.accent)
                    .a11y_hidden(),
            )
            .on_press(choose_identity),
    };

    let mut section = col()
        .key("form/key-section")
        .gap(4.)
        .child_exit(Transition::none())
        .child(icon_label(IconName::Key, "Key", t))
        .child(
            col()
                .key("form/key-box")
                .child_exit(Transition::none())
                .radius(8.)
                .border(1., t.control_border)
                .fill(t.panel)
                .clip_rounded(8.)
                .child(header)
                .children(key_notice(form, t))
                .child(list)
                .child(last),
        );
    if let Some(message) = form.key_error {
        section = section.child(error_text(message, t).key("form/key-error"));
    }
    section
}

fn key_notice(form: &Form, t: &Theme) -> Option<El> {
    let message: Option<&str> = match &form.keys {
        Keys::Loading(_) => {
            // The row stays while loading and fills after 2 s.
            Some(if form.unlock_hint() {
                "If Bitwarden asks you to unlock it, unlock it and wait."
            } else {
                ""
            })
        }
        Keys::Ready(keys) if keys.is_empty() => {
            Some("Bitwarden is locked or has no available SSH keys.")
        }
        Keys::Ready(_) => None,
        Keys::Failed(error) => Some(match error {
            AgentError::Unavailable => {
                "Bitwarden SSH agent not found. Open Bitwarden and enable the SSH agent in Settings."
            }
            AgentError::Refused => "Bitwarden rejected the request. Unlock it and try again.",
            AgentError::Timeout => "Bitwarden didn't respond in time. Unlock it and try again.",
            AgentError::Protocol(_) => "The SSH agent sent an unexpected response.",
        }),
    };
    let message = message?;
    Some(
        row()
            .key("form/key-notice")
            .items_start()
            .gap(8.)
            .px(10.)
            .py(6.)
            .child(sized(IconName::Error, 14.).color(t.warning).mt(2.))
            .child(
                text(message)
                    .font(type_::META)
                    .color(t.secondary_text)
                    .grow(1.)
                    .shrink()
                    .wrap(),
            ),
    )
}

fn key_row_key(index: usize) -> String {
    format!("form/key-{index}")
}

fn key_row(row_data: &Row, index: usize, selected: bool, t: &Theme) -> El {
    let name = if row_data.key.comment.is_empty() {
        "Untitled".to_owned()
    } else {
        row_data.key.comment.clone()
    };
    let fingerprint = row_data.key.fingerprint();
    let detail = match row_data.note {
        Some(note) => text(note).font(type_::META).color(t.warning).truncate(),
        None => text(key_detail_text(&row_data.key.key_type, &fingerprint))
            .font(rune::TextStyle::new(11.5, 400.).lh(type_::LINE).mono())
            .color(t.secondary_text)
            .truncate(),
    };
    let item = row()
        .key(key_row_key(index))
        .role("option")
        .label(format!("{name}, {}, {fingerprint}", row_data.key.key_type))
        .checked(selected)
        .focusable(true)
        .items_center()
        .gap(9.)
        .h(32.)
        .px(10.)
        .border(1., Color::TRANSPARENT)
        .focus_border(t.accent)
        .no_focus_ring()
        .child(radio_dot(selected, t))
        .child(
            text(name)
                .font(type_::BODY)
                .color(t.text)
                .grow(1.)
                .shrink()
                .truncate()
                .a11y_hidden(),
        )
        .child(detail.shrink().a11y_hidden())
        .on_press(move |s: &mut App, tx: &mut Tx| {
            if let Some(form) = s.ws.editing()
                && form.pick_row(index)
            {
                tx.focus(key_row_key(index), false);
            }
        });
    if selected {
        item.fill(Theme::fade(t.accent, 0.14))
    } else {
        item.hover_fill(t.hover)
    }
}

fn file_row(path: &Path, key: Option<&AgentKey>, t: &Theme) -> El {
    let name = path
        .file_name()
        .map_or_else(|| path.to_string_lossy(), |name| name.to_string_lossy())
        .into_owned();
    let detail = match key {
        Some(key) => text(key_detail_text(&key.key_type, &key.fingerprint()))
            .font(rune::TextStyle::new(11.5, 400.).lh(type_::LINE).mono())
            .color(t.secondary_text)
            .truncate(),
        None => text(INVALID_FILE)
            .font(type_::META)
            .color(t.danger)
            .truncate(),
    };
    row()
        .key("form/file-key-row")
        .role("option")
        .checked(true)
        .label(name.clone())
        .items_center()
        .gap(9.)
        .min_h(32.)
        .px(10.)
        .py(7.)
        .border_sides([1., 0., 0., 0.], t.border)
        .fill(Theme::fade(t.accent, 0.14))
        .child(radio_dot(true, t))
        .child(
            col()
                .grow(1.)
                .shrink()
                .min_w(0.)
                .child(text(name).font(type_::BODY).color(t.text).truncate())
                .child(detail),
        )
        .child(link("form/change-file", "Change…", t).on_press(choose_identity))
}

/// A text action with the accent colour, for secondary choices.
fn link(key: &'static str, label: &str, t: &Theme) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .items_center()
        .h(24.)
        .px(4.)
        .radius(4.)
        .border(1., Color::TRANSPARENT)
        .ghost_button(t)
        .child(
            text(label)
                .font(type_::META_MEDIUM)
                .color(t.accent)
                .a11y_hidden(),
        )
}

fn choose_identity(s: &mut App, tx: &mut Tx) {
    if s.ws.editing().is_none() {
        return;
    }
    tx.open_file(
        FileDialogOptions {
            title: "Choose Public Key".into(),
            ..FileDialogOptions::default()
        },
        |s: &mut App, result, _: &mut Tx| {
            if let Some(form) = s.ws.editing() {
                match result {
                    Ok(Some(path)) => form.pick_file(path),
                    Ok(None) => {}
                    Err(_) => form.message = Some("Couldn't open the file picker."),
                }
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(comment: &str) -> AgentKey {
        AgentKey {
            key_type: "ssh-ed25519".into(),
            blob: vec![
                0, 0, 0, 11, b's', b's', b'h', b'-', b'e', b'd', b'2', b'5', b'5', b'1', b'9',
            ],
            comment: comment.into(),
        }
    }

    #[test]
    fn validates_required_fields_and_port() {
        let errors =
            validate(["", "bad host", "65536", "", "", ""], true, &Identity::None).unwrap_err();
        assert_eq!(
            errors
                .fields
                .into_iter()
                .map(|(field, _)| field)
                .collect::<Vec<_>>(),
            [Field::Host, Field::Port, Field::User]
        );
        assert_eq!(errors.key, Some("Choose a key"));
        for port in ["0", "+22", "22.5", "dos"] {
            assert!(validate(["S", "host", port, "user", "", ""], false, &Identity::None).is_err());
        }
    }

    #[test]
    fn agent_mode_needs_a_key_or_a_file() {
        let values = ["S", "host", "22", "user", "", ""];
        let error = |identity| validate(values, true, &identity).unwrap_err().key;
        assert_eq!(error(Identity::None), Some("Choose a key"));
        assert_eq!(
            error(Identity::File {
                path: "/tmp/bad.pub".into(),
                key: None,
                chosen: true
            }),
            Some("This file isn't a valid public key.")
        );
        // The path a server already had is kept even if the file is gone.
        assert!(
            validate(
                values,
                true,
                &Identity::File {
                    path: "/tmp/old.pub".into(),
                    key: None,
                    chosen: false
                }
            )
            .is_ok()
        );
        // Password mode ignores the key.
        assert!(validate(values, false, &Identity::None).is_ok());
    }

    #[test]
    fn validates_agent_and_password_forms() {
        let file = |path: &str| Identity::File {
            path: path.into(),
            key: Some(key("c")),
            chosen: true,
        };
        let submission = validate(
            [" Casa ", "::1", "22", "ana", "", "/mi ruta/ñ"],
            true,
            &file("/tmp/clave ñ.pub"),
        )
        .unwrap();
        let server = submission.server;
        assert_eq!(server.name, "Casa");
        assert_eq!(server.initial_remote_path, Some("/mi ruta/ñ".into()));
        assert!(!server.pinned);
        assert!(submission.key.is_none());
        assert_eq!(
            server.auth,
            Auth::Agent {
                identity_pub: "/tmp/clave ñ.pub".into(),
                agent_socket: None
            }
        );

        let agent_key = key("Server");
        let submission = validate(
            ["Casa", "host", "22", "ana", "/tmp/agente", ""],
            true,
            &Identity::Agent(agent_key.clone()),
        )
        .unwrap();
        assert_eq!(submission.key, Some(agent_key));
        assert_eq!(
            submission.server.auth,
            Auth::Agent {
                identity_pub: PathBuf::new(),
                agent_socket: Some("/tmp/agente".into())
            }
        );

        // Blank fields are left out; the list shows the host for the name.
        let blank = validate(
            ["  ", "host", "22", "ana", "   ", ""],
            true,
            &Identity::Agent(key("Server")),
        )
        .unwrap()
        .server;
        assert_eq!(blank.name, "", "a blank name");
        assert_eq!(blank.display_name(), "host");
        assert_eq!(
            blank.auth,
            Auth::Agent {
                identity_pub: PathBuf::new(),
                agent_socket: None,
            },
            "a blank socket"
        );

        let stored = validate(
            ["Casa", "host", "22", "ana", "", ""],
            true,
            &Identity::Stored("/cfg/keys/ab.pub".into()),
        )
        .unwrap();
        assert!(stored.key.is_none());

        let server = validate(
            ["Casa", "host", "65535", "ana", "", ""],
            false,
            &Identity::None,
        )
        .unwrap()
        .server;
        assert_eq!(server.auth, Auth::Password);
        assert_eq!(server.port, 65535);
    }

    #[test]
    fn shortens_fingerprints_to_the_last_four_characters() {
        assert_eq!(
            short_fingerprint("SHA256:Nv9k5CyzST5gm9sN9kt+A2d/j0Nw8kvUzIVrJ8cyTC0"),
            "…yTC0"
        );
        assert_eq!(short_fingerprint("SHA256:abc"), "…abc");
        assert_eq!(
            key_detail_text(
                "ssh-ed25519",
                "SHA256:Nv9k5CyzST5gm9sN9kt+A2d/j0Nw8kvUzIVrJ8cyTC0"
            ),
            "ed25519 · …yTC0"
        );
    }

    #[test]
    fn a_server_from_the_ssh_configuration_keeps_using_it() {
        let config = Auth::SshConfig {
            user: "ana".into(),
            port: 2222,
        };
        let server = Server {
            port: 2222,
            auth: config.clone(),
            ..crate::tests::server("web-1", "Web", false)
        };
        let mut form = Form::new(Some(&server), None, None);
        form.inputs[Field::Port as usize] = TextEdit::new("22");
        let saved = form.validated().unwrap().server;
        assert_eq!((saved.auth, saved.port), (config, 22));
        form.use_config = false;
        assert_eq!(form.validated().unwrap().server.auth, Auth::Password);
    }

    #[test]
    fn choosing_an_agent_row_switches_back_from_a_file() {
        let mut form = Form::new(None, None, None);
        form.keys = Keys::Ready(vec![key("uno"), key("dos")]);
        form.pick_file(PathBuf::from("/tmp/clave.pub"));
        assert!(matches!(form.identity, Identity::File { .. }));
        // The agent rows stay listed while a file is chosen.
        assert_eq!(form.rows().len(), 2);
        assert!(form.pick_row(1));
        assert!(matches!(form.identity, Identity::Agent(_)));
    }

    #[test]
    fn arrow_keys_move_within_the_list() {
        assert_eq!(step_row(0, None, 1), None);
        assert_eq!(step_row(3, None, 1), Some(0));
        assert_eq!(step_row(3, None, -1), Some(2));
        assert_eq!(step_row(3, Some(0), 1), Some(1));
        assert_eq!(step_row(3, Some(2), 1), Some(2));
        assert_eq!(step_row(3, Some(0), -1), Some(0));
    }

    #[test]
    fn the_icon_grid_moves_by_rows_and_columns_without_wrapping() {
        assert_eq!(step_icon(0, &Key::Right), Some(1));
        assert_eq!(step_icon(0, &Key::Left), None);
        assert_eq!(step_icon(0, &Key::Down), Some(6));
        assert_eq!(step_icon(6, &Key::Down), None);
        assert_eq!(step_icon(7, &Key::Up), Some(1));
        assert_eq!(step_icon(11, &Key::Right), None);
        assert_eq!(step_icon(4, &Key::End), Some(11));
        assert_eq!(step_icon(4, &Key::Enter), None);
    }

    #[test]
    fn the_icon_is_kept_through_edits_and_saved_only_when_not_the_default() {
        let mut server = validate(["", "h", "22", "u", "", ""], false, &Identity::None)
            .unwrap()
            .server;
        server.id = "a".into();
        server.icon = Some("database".into());
        let form = Form::new(Some(&server), None, None);
        assert_eq!(form.icon, "database");
        assert_eq!(
            form.validated().unwrap().server.icon.as_deref(),
            Some("database")
        );
        let duplicate = Form::duplicate(&server, None, None);
        assert_eq!(duplicate.icon, "database");
        let mut new = Form::new(None, None, None);
        new.inputs[Field::Host as usize] = TextEdit::new("h");
        new.inputs[Field::User as usize] = TextEdit::new("u");
        new.agent = false;
        assert_eq!(new.validated().unwrap().server.icon, None);
    }
}
