use std::{io, path::PathBuf};

use gpui::WindowAppearance;
use vela_core::{ConnectionSpec, config};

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
    /// process environment. GPUI tests run their tasks on the test thread.
    pub static TEST_CONFIG: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
    pub static TEST_UPDATE_BASE_URL: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    pub static TEST_EDITOR_ROOT: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
    pub static TEST_EDITOR_PICKER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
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

/// Only the real configuration directory may be migrated from vSCP. Isolated
/// dev and test runs must never touch the user's legacy files.
pub fn uses_default_config() -> bool {
    config_override().is_none()
}

pub fn isolate_known_hosts(spec: &mut ConnectionSpec) {
    if let Some(dir) = config_override() {
        spec.known_hosts = Some(dir.join("known_hosts"));
    }
}

pub fn autoconnect() -> Option<String> {
    value("VELA_DEV_AUTOCONNECT")
}

pub fn left_source() -> Option<String> {
    value("VELA_DEV_LEFT")
}

pub fn appearance() -> Option<WindowAppearance> {
    match value("VELA_DEV_THEME").as_deref() {
        Some("light") => Some(WindowAppearance::Light),
        Some("dark") => Some(WindowAppearance::Dark),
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

pub fn mcp_view() -> Option<String> {
    value("VELA_DEV_MCP_VIEW")
}

pub fn mcp_advanced() -> bool {
    value("VELA_DEV_MCP_ADVANCED").as_deref() == Some("1")
}

pub fn mcp_diff() -> Option<String> {
    value("VELA_DEV_MCP_DIFF")
}

pub fn settings_page() -> Option<String> {
    value("VELA_DEV_SETTINGS")
}

pub fn settings_search() -> Option<String> {
    value("VELA_DEV_SETTINGS_SEARCH")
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

pub fn hide_sidebar() -> bool {
    value("VELA_DEV_HIDE_SIDEBAR").as_deref() == Some("1")
}

pub fn reduce_transparency() -> Option<bool> {
    match value("VELA_DEV_REDUCE_TRANSPARENCY")?.as_str() {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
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

/// `VELA_DEV_KEX=pq|classical|unknown` replaces every session's reported key
/// exchange in the header indicator, for captures.
pub fn kex() -> Option<crate::connection_security::Security> {
    crate::connection_security::sample(&value("VELA_DEV_KEX")?)
}

pub fn logging() -> bool {
    value("VELA_DEV_LOG").as_deref() == Some("1")
}

pub fn log(message: impl std::fmt::Display) {
    if logging() {
        eprintln!("Vela: {message}");
    }
}

/// Prints each keystroke with its resolved action and key context stack when
/// `VELA_DEV_LOG=1`. The subscription lives as long as the application.
pub fn trace_keystrokes(cx: &mut gpui::App) {
    if !cfg!(feature = "dev") || !logging() {
        return;
    }
    cx.observe_keystrokes(|event, _, _| {
        let action = event.action.as_ref().map_or("none", |action| action.name());
        eprintln!(
            "[keys] {:?} action={action} contexts={:?}",
            event.keystroke, event.context_stack
        );
    })
    .detach();
}

pub fn remote_delay() -> std::time::Duration {
    value("VELA_DEV_REMOTE_DELAY_MS")
        .and_then(|value| value.parse().ok())
        .map_or(std::time::Duration::ZERO, std::time::Duration::from_millis)
}

pub fn local_root() -> Option<PathBuf> {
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

pub fn window_width() -> Option<f32> {
    value("VELA_DEV_WINDOW_WIDTH")
        .and_then(|value| value.parse::<u16>().ok())
        .filter(|&width| width >= 640)
        .map(f32::from)
}

pub fn floating_window() -> bool {
    value("VELA_DEV_WINDOW_FLOAT").as_deref() == Some("1")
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

pub fn file_drag(side: crate::pane::Side) -> Option<(PathBuf, PathBuf)> {
    use crate::pane::Side;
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

pub fn marquee(side: crate::pane::Side) -> Option<(PathBuf, PathBuf)> {
    use crate::pane::Side;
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
    value("VELA_DEV_STAGING_ROOT").map(PathBuf::from)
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

/// Opens the floating menu of the server with this display name at its row's centre at startup.
pub fn row_menu() -> Option<String> {
    value("VELA_DEV_ROW_MENU")
}

/// `<name>:<dy>` shows the card of the server with that display name dragged
/// `dy` px from its slot and holds it there, for visual checks.
pub fn drag() -> Option<(String, f32)> {
    let value = value("VELA_DEV_DRAG")?;
    let (name, dy) = value.rsplit_once(':')?;
    Some((name.to_owned(), dy.parse().ok()?))
}

/// `1` or `0` overrides the system "reduce motion" setting.
pub fn reduce_motion() -> Option<bool> {
    match value("VELA_DEV_REDUCE_MOTION")?.as_str() {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

pub enum FormRequest {
    New,
    Edit(String),
    Duplicate(String),
}

/// `new` opens the new-server form at startup, `edit:<name>` opens the form of
/// that server, and `duplicate:<name>` opens it prefilled as a new copy.
pub fn form() -> Option<FormRequest> {
    let value = value("VELA_DEV_FORM")?;
    match value.split_once(':') {
        Some(("edit", name)) => Some(FormRequest::Edit(name.to_owned())),
        Some(("duplicate", name)) => Some(FormRequest::Duplicate(name.to_owned())),
        None if value == "new" => Some(FormRequest::New),
        _ => None,
    }
}

pub fn edit_view() -> Option<String> {
    value("VELA_DEV_EDIT_VIEW")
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

pub fn agent_edit() -> bool {
    value("VELA_DEV_AGENT_EDIT").as_deref() == Some("1")
}

pub fn editor_menu() -> bool {
    value("VELA_DEV_EDITOR_MENU").as_deref() == Some("1")
}

pub fn prompt() -> Option<String> {
    value("VELA_DEV_PROMPT")
}

pub fn empty_confirm() -> bool {
    value("VELA_DEV_EMPTY_CONFIRM").as_deref() == Some("1")
}

/// The editor picker is always shown on macOS. On Linux it is a capture hook.
pub fn editor_picker() -> bool {
    #[cfg(test)]
    if TEST_EDITOR_PICKER.get() {
        return true;
    }
    cfg!(target_os = "macos") || value("VELA_DEV_EDITOR_PICKER").as_deref() == Some("1")
}

/// Roots searched for editor bundles, in order.
pub fn editor_roots() -> Vec<PathBuf> {
    #[cfg(test)]
    if let Some(root) = TEST_EDITOR_ROOT.with(|root| root.borrow().clone()) {
        return vec![root];
    }
    #[cfg(target_os = "macos")]
    {
        let home = std::env::home_dir();
        let mut roots = vec![PathBuf::from("/Applications")];
        if let Some(home) = home {
            roots.push(home.join("Applications"));
        }
        roots.push(PathBuf::from("/System/Applications"));
        roots
    }
    #[cfg(not(target_os = "macos"))]
    {
        value("VELA_DEV_EDITOR_ROOT")
            .map(|root| vec![PathBuf::from(root)])
            .unwrap_or_default()
    }
}

/// Opens `path` the way a double click should. Text goes to the editor chosen
/// in Settings or, without one, to the default text editor (`open -t`). Anything
/// else opens with its default application. The real path, with symbolic links
/// resolved, decides whether the file is text.
pub fn terminal_view() -> bool {
    value("VELA_DEV_VIEW").as_deref() == Some("terminal")
}

pub fn terminal_tabs() -> usize {
    value("VELA_DEV_TERMINAL_TABS")
        .and_then(|value| value.parse().ok())
        .unwrap_or(1)
        .clamp(1, 32)
}

pub fn terminal_input() -> Option<String> {
    // An empty write keeps the PTY event loop polling for writability.
    value("VELA_DEV_TERMINAL_INPUT")
        .filter(|text| !text.is_empty())
        .map(|text| {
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
        })
}

pub fn terminal_root() -> Option<PathBuf> {
    value("VELA_DEV_TERMINAL_ROOT").map(PathBuf::from)
}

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

pub fn launches_suppressed() -> bool {
    value("VELA_DEV_EDITOR").as_deref() == Some("none")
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
