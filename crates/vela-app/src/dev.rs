//! `VELA_DEV_*` development hooks (see AGENTS.md). They are read only in
//! tests and with the `dev` Cargo feature.

use std::{io, path::PathBuf};

use vela_core::{ConnectionSpec, config};

use crate::activity::ServerActivity;

fn value(key: &str) -> Option<String> {
    if cfg!(any(test, feature = "dev")) {
        std::env::var(key).ok()
    } else {
        None
    }
}

#[cfg(test)]
thread_local! {
    /// Lets a test own the configuration directory without touching the
    /// process environment.
    pub static TEST_CONFIG: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
    /// The SSH configuration whose hosts a test offers.
    pub static TEST_SSH_CONFIG: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
    /// Draws the macOS title bar at this height.
    pub static TEST_TITLEBAR: std::cell::Cell<Option<f32>> = const { std::cell::Cell::new(None) };
    /// Shows the editor picker over this folder of fake `.app` bundles.
    pub static TEST_EDITORS: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
    /// Keeps update checks off the network.
    pub static TEST_UPDATE_BASE_URL: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

fn config_override() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(dir) = TEST_CONFIG.with(|dir| dir.borrow().clone()) {
        return Some(dir);
    }
    value("VELA_CONFIG_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

pub fn config_directory() -> io::Result<PathBuf> {
    config_override().map_or_else(config::default_directory, Ok)
}

/// Only the real configuration directory may be migrated from vSCP.
pub fn uses_default_config() -> bool {
    config_override().is_none()
}

pub fn isolate_known_hosts(spec: &mut ConnectionSpec) {
    if let Some(dir) = config_override() {
        spec.known_hosts = Some(dir.join("known_hosts"));
    }
    if let Some(config) = ssh_config_override() {
        spec.ssh_config = Some(config);
    }
}

fn ssh_config_override() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(path) = TEST_SSH_CONFIG.with(|path| path.borrow().clone()) {
        return Some(path);
    }
    value("VELA_DEV_SSH_CONFIG").map(PathBuf::from)
}

/// The SSH configuration to offer hosts from and what `~` means in it:
/// `VELA_DEV_SSH_CONFIG` with its folder, or the user's own. A run with its own
/// configuration directory never reads the user's.
pub fn ssh_config() -> Option<(PathBuf, PathBuf)> {
    if let Some(config) = ssh_config_override() {
        let folder = config.parent()?.to_owned();
        return Some((config, folder));
    }
    if !uses_default_config() {
        return None;
    }
    vela_core::ssh_config::default_path().zip(std::env::home_dir())
}

/// `VELA_DEV_PALETTE=<text>` opens Go to with that text, after autoconnect if
/// there is one.
pub fn palette() -> Option<String> {
    value("VELA_DEV_PALETTE")
}

pub fn autoconnect() -> Option<String> {
    value("VELA_DEV_AUTOCONNECT")
}

/// `VELA_DEV_THEME=light|dark`: `Some(true)` for dark.
pub fn appearance() -> Option<bool> {
    match value("VELA_DEV_THEME").as_deref() {
        Some("light") => Some(false),
        Some("dark") => Some(true),
        _ => None,
    }
}

pub fn theme_ids() -> Option<(String, String)> {
    let value = value("VELA_DEV_THEME_ID")?;
    Some(match value.split_once(',') {
        Some((light, dark)) => (light.into(), dark.into()),
        None => (value.clone(), value),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerState {
    Connecting,
    ConnectingCancel,
    Error,
    ErrorDetails,
    ErrorAuth,
}

pub fn server_state() -> Option<ServerState> {
    match value("VELA_DEV_SERVER_STATE").as_deref() {
        Some("connecting") => Some(ServerState::Connecting),
        Some("connecting-cancel") => Some(ServerState::ConnectingCancel),
        Some("error") => Some(ServerState::Error),
        Some("error-details") => Some(ServerState::ErrorDetails),
        Some("error-auth") => Some(ServerState::ErrorAuth),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UpdatePreview {
    Checking,
    Available,
    Confirm,
    Installing(f32),
    Error,
}

pub fn update_state() -> Option<UpdatePreview> {
    let raw = value("VELA_DEV_UPDATE_STATE")?;
    if let Some(pct) = raw.strip_prefix("installing:") {
        let pct = pct.parse::<f32>().ok()?.clamp(0., 100.);
        return Some(UpdatePreview::Installing(pct / 100.));
    }
    match raw.as_str() {
        "checking" => Some(UpdatePreview::Checking),
        "available" => Some(UpdatePreview::Available),
        "confirm" => Some(UpdatePreview::Confirm),
        "installing" => Some(UpdatePreview::Installing(0.45)),
        "error" => Some(UpdatePreview::Error),
        _ => None,
    }
}

/// `VELA_DEV_SETTINGS`: the Settings page, dialog or menu to open.
pub fn settings_page() -> Option<String> {
    value("VELA_DEV_SETTINGS")
}

pub fn settings_search() -> Option<String> {
    value("VELA_DEV_SETTINGS_SEARCH")
}

/// `VELA_DEV_MCP_VIEW=harnesses|server:<display name>|profile:<id>`.
pub fn mcp_view() -> Option<String> {
    value("VELA_DEV_MCP_VIEW")
}

pub fn mcp_advanced() -> bool {
    value("VELA_DEV_MCP_ADVANCED").as_deref() == Some("1")
}

pub fn mcp_diff() -> Option<String> {
    value("VELA_DEV_MCP_DIFF")
}

pub fn agent_edit() -> bool {
    value("VELA_DEV_AGENT_EDIT").as_deref() == Some("1")
}

pub fn editor_menu() -> bool {
    value("VELA_DEV_EDITOR_MENU").as_deref() == Some("1")
}

/// The editor picker is always shown on macOS. On Linux it is a capture hook.
pub fn editor_picker() -> bool {
    #[cfg(test)]
    if TEST_EDITORS.with(|root| root.borrow().is_some()) {
        return true;
    }
    cfg!(target_os = "macos") || value("VELA_DEV_EDITOR_PICKER").as_deref() == Some("1")
}

/// Roots searched for editor bundles, in order.
pub fn editor_roots() -> Vec<PathBuf> {
    #[cfg(test)]
    if let Some(root) = TEST_EDITORS.with(|root| root.borrow().clone()) {
        return vec![root];
    }
    if let Some(root) = value("VELA_DEV_EDITOR_ROOT") {
        return vec![PathBuf::from(root)];
    }
    if cfg!(target_os = "macos") {
        let mut roots = vec![PathBuf::from("/Applications")];
        roots.extend(std::env::home_dir().map(|home| home.join("Applications")));
        roots.push(PathBuf::from("/System/Applications"));
        roots
    } else {
        Vec::new()
    }
}

pub fn hide_sidebar() -> bool {
    value("VELA_DEV_HIDE_SIDEBAR").as_deref() == Some("1")
}

fn flag(key: &str) -> Option<bool> {
    match value(key)?.as_str() {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

pub fn reduce_transparency() -> Option<bool> {
    flag("VELA_DEV_REDUCE_TRANSPARENCY")
}

/// `1` or `0` overrides the system "reduce motion" setting.
pub fn reduce_motion() -> Option<bool> {
    flag("VELA_DEV_REDUCE_MOTION")
}

pub fn glass() -> Option<vela_core::appearance::Glass> {
    use crate::components::slider::{MAX, MIN};
    let value = value("VELA_DEV_GLASS")?;
    let (chrome, content) = value.split_once(',')?;
    let (chrome, content) = (chrome.parse().ok()?, content.parse().ok()?);
    ((MIN..=MAX).contains(&chrome) && (MIN..=MAX).contains(&content)).then_some(
        vela_core::appearance::Glass {
            enabled: true,
            chrome,
            content,
        },
    )
}

/// `VELA_DEV_KEX=pq|classical|unknown`, the raw value.
pub fn kex() -> Option<String> {
    value("VELA_DEV_KEX")
}

pub fn logging() -> bool {
    value("VELA_DEV_LOG").as_deref() == Some("1")
}

pub fn log(message: impl std::fmt::Display) {
    if logging() {
        eprintln!("Vela: {message}");
    }
}

pub fn window_width() -> Option<f32> {
    value("VELA_DEV_WINDOW_WIDTH")
        .and_then(|value| value.parse::<u16>().ok())
        .filter(|&width| width >= 640)
        .map(f32::from)
}

/// Asks a tiling window manager to float the window.
pub fn floating_window() -> bool {
    value("VELA_DEV_WINDOW_FLOAT").as_deref() == Some("1")
}

pub fn row_menu() -> Option<String> {
    value("VELA_DEV_ROW_MENU")
}

/// Opens the header's ⋯ menu once a server connects.
pub fn server_menu() -> bool {
    value("VELA_DEV_SERVER_MENU").as_deref() == Some("1")
}

/// Text that fills the server list's search.
pub fn server_search() -> Option<String> {
    value("VELA_DEV_SERVER_SEARCH")
}

/// `<name>:<failed|unuploaded|percentage>[,…]`: what those servers' rows show
/// as their activity.
pub fn server_activity() -> Vec<(String, ServerActivity)> {
    let value = value("VELA_DEV_SERVER_ACTIVITY").unwrap_or_default();
    let entry = |entry: &str| {
        let (name, state) = entry.rsplit_once(':')?;
        let mut activity = ServerActivity::default();
        match state {
            "failed" => activity.failed = 1,
            "unuploaded" => activity.unuploaded = 1,
            percent => activity.running = Some(percent.parse::<f32>().ok()? / 100.),
        }
        Some((name.to_owned(), activity))
    };
    value.split(',').filter_map(entry).collect()
}

/// `<name>:<dy>` holds that server's card dragged `dy` px from its slot.
pub fn drag() -> Option<(String, f32)> {
    let value = value("VELA_DEV_DRAG")?;
    let (name, dy) = value.rsplit_once(':')?;
    Some((name.to_owned(), dy.parse().ok()?))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FormRequest {
    New,
    Edit(String),
    Duplicate(String),
}

pub fn form() -> Option<FormRequest> {
    let value = value("VELA_DEV_FORM")?;
    match value.split_once(':') {
        Some(("edit", name)) => Some(FormRequest::Edit(name.to_owned())),
        Some(("duplicate", name)) => Some(FormRequest::Duplicate(name.to_owned())),
        None if value == "new" => Some(FormRequest::New),
        _ => None,
    }
}

pub fn form_file() -> Option<PathBuf> {
    value("VELA_DEV_FORM_FILE").map(PathBuf::from)
}

pub fn form_key() -> Option<String> {
    value("VELA_DEV_FORM_KEY")
}

pub fn form_advanced() -> bool {
    value("VELA_DEV_FORM_ADVANCED").as_deref() == Some("1")
}

pub fn form_password() -> bool {
    value("VELA_DEV_FORM_PASSWORD").as_deref() == Some("1")
}

#[cfg(any(test, feature = "dev"))]
pub fn prompt() -> Option<String> {
    value("VELA_DEV_PROMPT")
}

/// `VELA_TRACE_STARTUP=1` prints the first-frame startup time (any build).
pub fn trace_startup() -> bool {
    std::env::var("VELA_TRACE_STARTUP").is_ok_and(|value| value == "1")
}

pub fn update_base_url() -> Option<String> {
    #[cfg(test)]
    if let Some(url) = TEST_UPDATE_BASE_URL.with(|url| url.borrow().clone()) {
        return Some(url);
    }
    value("VELA_DEV_UPDATE_URL")
}

pub fn update_pubkey() -> Option<String> {
    value("VELA_DEV_UPDATE_PUBKEY")
}

pub fn update_version() -> Option<String> {
    value("VELA_DEV_UPDATE_VERSION")
}

/// `VELA_DEV_FORM_ICONS=1` opens the form's sidebar icon picker.
pub fn form_icons() -> bool {
    value("VELA_DEV_FORM_ICONS").as_deref() == Some("1")
}

/// `VELA_DEV_VIEW=terminal|both` opens that view after autoconnect.
pub fn terminal_view() -> bool {
    value("VELA_DEV_VIEW").as_deref() == Some("terminal") || both_view()
}

pub fn both_view() -> bool {
    value("VELA_DEV_VIEW").as_deref() == Some("both")
}

/// `VELA_DEV_TERMINAL_TABS=<1–32>`: tabs opened with `VELA_DEV_VIEW=terminal`.
pub fn terminal_tabs() -> usize {
    value("VELA_DEV_TERMINAL_TABS")
        .and_then(|value| value.parse().ok())
        .unwrap_or(1)
        .clamp(1, 32)
}

/// `VELA_DEV_TERMINAL_INPUT`, with `\n`, `\r` and `\\` decoded.
pub fn terminal_input() -> Option<String> {
    // An empty write keeps the PTY event loop polling for writability.
    value("VELA_DEV_TERMINAL_INPUT")
        .filter(|text| !text.is_empty())
        .map(|text| decode_escapes(&text))
}

fn decode_escapes(text: &str) -> String {
    let mut chars = text.chars().peekable();
    let mut input = String::new();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            let escaped = match chars.peek() {
                Some('n') => Some('\n'),
                Some('r') => Some('\r'),
                Some('\\') => Some('\\'),
                _ => None,
            };
            if let Some(escaped) = escaped {
                chars.next();
                input.push(escaped);
                continue;
            }
        }
        input.push(ch);
    }
    input
}

pub fn terminal_root() -> Option<PathBuf> {
    value("VELA_DEV_TERMINAL_ROOT").map(PathBuf::from)
}

/// `VELA_DEV_TERMINAL_CONF=<id>:<path>`, or the `VELA_DEV_KITTY_CONF` alias.
pub fn terminal_conf() -> Option<(String, PathBuf)> {
    if let Some(value) = value("VELA_DEV_TERMINAL_CONF")
        && let Some((id, path)) = value.split_once(':')
    {
        return Some((id.to_owned(), PathBuf::from(path)));
    }
    value("VELA_DEV_KITTY_CONF").map(|path| ("kitty".into(), PathBuf::from(path)))
}

pub fn terminal_font_size() -> Option<f32> {
    value("VELA_DEV_TERMINAL_FONT_SIZE")
        .and_then(|value| value.parse::<f32>().ok())
        .filter(|size| size.is_finite() && *size > 0.)
}

/// `VELA_DEV_EDITOR=none` suppresses editor and external terminal launches.
pub fn launches_suppressed() -> bool {
    value("VELA_DEV_EDITOR").as_deref() == Some("none")
}

// Files.
pub fn left_source() -> Option<String> {
    value("VELA_DEV_LEFT")
}

pub fn remote_delay() -> std::time::Duration {
    value("VELA_DEV_REMOTE_DELAY_MS")
        .and_then(|value| value.parse().ok())
        .map_or(std::time::Duration::ZERO, std::time::Duration::from_millis)
}

pub fn local_root() -> Option<PathBuf> {
    // Tests list their own folder, never the user's home.
    #[cfg(test)]
    if let Some(dir) = TEST_CONFIG.with(|dir| dir.borrow().clone()) {
        return Some(dir);
    }
    value("VELA_DEV_LOCAL_ROOT")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

pub fn expanded_paths() -> Vec<PathBuf> {
    value("VELA_DEV_EXPAND")
        .into_iter()
        .flat_map(|value| value.split(',').map(PathBuf::from).collect::<Vec<_>>())
        .filter(|path| {
            path.components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
        })
        .collect()
}

pub fn transfer() -> Option<vela_core::transfer::Spec> {
    use vela_core::transfer::{Direction, Spec};
    let value = value("VELA_DEV_TRANSFER")?;
    let mut parts = value.splitn(3, ':');
    let direction = match parts.next()? {
        "upload" => Direction::Upload,
        "download" => Direction::Download,
        _ => return None,
    };
    let source = PathBuf::from(parts.next()?);
    let destination = PathBuf::from(parts.next()?);
    (source.has_root() && destination.has_root()).then(|| Spec {
        direction,
        sources: vec![source],
        destination,
    })
}

pub fn transfer_expanded() -> bool {
    value("VELA_DEV_TRANSFER_EXPANDED").as_deref() == Some("1")
}

pub fn file_state() -> Option<String> {
    value("VELA_DEV_FILE_STATE")
}

pub fn file_drag(side: crate::files::Side) -> Option<(PathBuf, PathBuf)> {
    use crate::files::Side;
    use std::path::Component;

    let value = value("VELA_DEV_FILE_DRAG")?;
    let mut fields = value.splitn(3, ':');
    let preview_side = match fields.next()? {
        "local" => Side::Local,
        "remote" => Side::Remote,
        _ => return None,
    };
    let source = PathBuf::from(fields.next()?);
    let hover = PathBuf::from(fields.next()?);
    (preview_side == side
        && !source.as_os_str().is_empty()
        && !hover.as_os_str().is_empty()
        && source
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        && (hover == std::path::Path::new(".")
            || hover
                .components()
                .all(|part| matches!(part, Component::Normal(_)))))
    .then_some((source, hover))
}

pub fn marquee(side: crate::files::Side) -> Option<(PathBuf, PathBuf)> {
    use crate::files::Side;
    use std::path::Component;

    let value = value("VELA_DEV_MARQUEE")?;
    let mut fields = value.splitn(3, ':');
    let preview_side = match fields.next()? {
        "local" => Side::Local,
        "remote" => Side::Remote,
        _ => return None,
    };
    let source = PathBuf::from(fields.next()?);
    let hover = PathBuf::from(fields.next()?);
    (preview_side == side
        && !source.as_os_str().is_empty()
        && !hover.as_os_str().is_empty()
        && source
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        && (hover == std::path::Path::new(".")
            || hover
                .components()
                .all(|part| matches!(part, Component::Normal(_)))))
    .then_some((source, hover))
}

pub fn transfer_delay() -> std::time::Duration {
    value("VELA_DEV_TRANSFER_DELAY_MS")
        .and_then(|value| value.parse().ok())
        .map_or(std::time::Duration::ZERO, std::time::Duration::from_millis)
}

pub fn copy_paths() -> Vec<PathBuf> {
    value("VELA_DEV_COPY")
        .into_iter()
        .flat_map(|paths| paths.split(',').map(PathBuf::from).collect::<Vec<_>>())
        .collect()
}

pub fn paste_remote() -> bool {
    value("VELA_DEV_PASTE").as_deref() == Some("remote")
}

pub fn staging_root() -> Option<PathBuf> {
    let root = value("VELA_DEV_STAGING_ROOT").map(PathBuf::from);
    // Vela clears old copies when it starts, so tests keep away from the real ones.
    #[cfg(test)]
    let root = root.or_else(|| Some(concat!(env!("OUT_DIR"), "/test-staging").into()));
    root
}

pub fn drop_highlight() -> bool {
    value("VELA_DEV_DROP_HIGHLIGHT").as_deref() == Some("1")
}

pub fn edit_path() -> Option<PathBuf> {
    value("VELA_DEV_EDIT")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

pub fn edit_root() -> io::Result<PathBuf> {
    if let Some(dir) = config_override() {
        return Ok(dir.join("edit-cache"));
    }
    vela_core::edit::default_root("Vela")
}

pub fn edit_view() -> Option<String> {
    value("VELA_DEV_EDIT_VIEW")
}

pub fn empty_confirm() -> bool {
    value("VELA_DEV_EMPTY_CONFIRM").as_deref() == Some("1")
}

pub fn open_file(path: &std::path::Path, editor: Option<&std::path::Path>) -> io::Result<()> {
    if launches_suppressed() {
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
        let mut command = std::process::Command::new("/usr/bin/open");
        if vela_core::local::is_text(&real)? {
            match editor {
                Some(editor) => command.arg("-a").arg(editor),
                None => command.arg("-t"),
            };
        }
        run(command.arg(path), "Couldn't open the file")
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = editor;
        run(
            std::process::Command::new("xdg-open").arg(path),
            "Couldn't open the file",
        )
    }
    // Like xdg-open, Windows uses the file's associated application. Text
    // without an association opens in Notepad instead of the "Open with" list.
    #[cfg(windows)]
    {
        let _ = editor;
        match windows_shell::open(path) {
            Err(error)
                if error.raw_os_error() == Some(windows_shell::NO_ASSOCIATION)
                    && vela_core::local::is_text(path)? =>
            {
                let notepad = vela_core::platform::system_tool("notepad.exe");
                std::process::Command::new(notepad)
                    .arg(path)
                    .spawn()
                    .map(drop)
            }
            result => result,
        }
    }
}

/// Opens `path` with its default application, whatever its type.
pub fn open_default(path: &std::path::Path) -> io::Result<()> {
    if launches_suppressed() {
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        run(
            std::process::Command::new("/usr/bin/open").arg(path),
            "Couldn't open the file",
        )
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        run(
            std::process::Command::new("xdg-open").arg(path),
            "Couldn't open the file",
        )
    }
    #[cfg(windows)]
    {
        windows_shell::open(path)
    }
}

#[cfg(windows)]
pub mod windows_shell {
    use std::{ffi::c_void, io, os::windows::ffi::OsStrExt, path::Path};

    /// `SE_ERR_NOASSOC`: no application is associated with the file type.
    pub const NO_ASSOCIATION: i32 = 31;

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            window: *mut c_void,
            operation: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show: i32,
        ) -> isize;
    }

    fn wide(text: &std::ffi::OsStr) -> Vec<u16> {
        text.encode_wide().chain([0]).collect()
    }

    /// Opens `path` the way a double click in Explorer would.
    pub fn open(path: &Path) -> io::Result<()> {
        const SW_SHOWNORMAL: i32 = 1;
        let operation = wide("open".as_ref());
        let file = wide(path.as_os_str());
        // SAFETY: both strings are NUL-terminated and outlive the call; the
        // other pointers may be null.
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                operation.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        // Values above 32 mean success; lower ones are error codes.
        if result > 32 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(result as i32))
        }
    }

    /// Opens an Explorer window on the folder with `path` selected. Explorer
    /// exits with 1 even when it succeeds, so only the launch is checked.
    pub fn reveal(path: &Path) -> io::Result<()> {
        use std::os::windows::process::CommandExt;
        let mut argument = std::ffi::OsString::from("/select,\"");
        argument.push(path.as_os_str());
        argument.push("\"");
        std::process::Command::new("explorer.exe")
            .raw_arg(argument)
            .spawn()
            .map(drop)
    }
}

// Reap the child and check Launch Services' exit status on the caller's
// background executor.
#[cfg(unix)]
fn run(command: &mut std::process::Command, failure: &str) -> io::Result<()> {
    if command.status()?.success() {
        Ok(())
    } else {
        Err(io::Error::other(failure.to_owned()))
    }
}

pub fn path_input() -> Option<String> {
    value("VELA_DEV_PATH_INPUT")
}

#[cfg(test)]
mod tests {
    #[test]
    fn terminal_input_decodes_escapes() {
        assert_eq!(super::decode_escapes(r"ls\n\\x\q"), "ls\n\\x\\q");
        assert_eq!(super::decode_escapes(r"a\rb"), "a\rb");
    }
}
