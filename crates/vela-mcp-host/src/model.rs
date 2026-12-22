//! What the MCP views show, independent of any UI toolkit.

use std::{borrow::Cow, collections::HashMap, io, path::Path};

use vela_core::Auth;
use vela_mcp::{
    ApprovalPreview, Decision, McpConfig, PermissionProfile, ServerAvailability, ServerMcpPolicy,
    config::{ExecMode, RollbackConfig},
    executor::{LEGACY_RECURSIVE, RECURSIVE},
    harness::{
        self, ChangeReport, EntryState, HarnessEnv, HarnessError, HarnessId, HarnessStatus,
        InstallOptions, VelaCommand,
    },
    presets,
};

/// One path of an approval: a lone path, or the two ends of a move or transfer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TargetLine {
    pub label: Option<&'static str>,
    pub value: String,
}

pub struct ApprovalText<'a> {
    /// Destination of the operation (paths, or the working directory for a
    /// command), escaped and capped. Empty when the operation has no path.
    pub targets: Vec<TargetLine>,
    pub tooltip_lines: Vec<String>,
    pub command: Option<Cow<'a, str>>,
}

pub fn approval_text<'a>(preview: &'a ApprovalPreview, server: &str) -> ApprovalText<'a> {
    let paths: Vec<_> = preview
        .paths
        .iter()
        .map(|path| escape_approval_value(path))
        .collect();
    let command = preview.command.as_deref().map(escape_approval_value);
    let mut tooltip_lines = match (paths.as_slice(), &command) {
        ([from, to], None) => match preview.operation.as_str() {
            "transfer_upload" => vec![
                format!("From (local): {from}"),
                format!("To ({}): {to}", escape_approval_value(server)),
            ],
            "transfer_download" => vec![
                format!("From ({}): {from}", escape_approval_value(server)),
                format!("To (local): {to}"),
            ],
            _ => vec![format!("From: {from}"), format!("To: {to}")],
        },
        (_, Some(command)) => std::iter::once(command.to_string())
            .chain(
                paths
                    .iter()
                    .map(|path| format!("Working directory: {path}")),
            )
            .collect(),
        _ => paths.iter().map(ToString::to_string).collect(),
    };
    let parameter = match preview.scope_parameter.as_deref() {
        Some(RECURSIVE) => Some("Recursive"),
        None if preview.operation == "fs_delete" => Some("File"),
        parameter => parameter,
    }
    .map(escape_approval_value);
    if let Some(parameter) = &parameter {
        tooltip_lines.push(parameter.to_string());
    }
    let cap = |value: &str| match value.char_indices().nth(240) {
        Some((end, _)) => format!("{}…", &value[..end]),
        None => value.to_owned(),
    };
    let targets = match (paths.as_slice(), preview.operation.as_str()) {
        ([from, to], "transfer_upload" | "transfer_download" | "fs_move") if command.is_none() => {
            vec![
                TargetLine {
                    label: Some("From"),
                    value: cap(from),
                },
                TargetLine {
                    label: Some("To"),
                    value: cap(to),
                },
            ]
        }
        (paths, _) => paths
            .iter()
            .map(|path| TargetLine {
                label: command.is_some().then_some("In"),
                value: cap(path),
            })
            .collect(),
    };
    ApprovalText {
        targets,
        tooltip_lines,
        command,
    }
}

/// What an operation does, to pick its icon.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OperationKind {
    List,
    Stat,
    Read,
    Write,
    Edit,
    CreateFolder,
    Move,
    Delete,
    Permissions,
    Upload,
    Download,
    Command,
    Connect,
    Other,
}

/// An operation explained in plain language.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OperationLine {
    pub kind: OperationKind,
    pub text: String,
    /// Destructive operations use the danger tone.
    pub danger: bool,
}

/// Explains an MCP operation name (`fs_write`, `exec_command`…) in a sentence.
/// `scope_parameter` refines `fs_delete` (recursive or empty folder only).
pub fn operation_line(operation: &str, scope_parameter: Option<&str>) -> OperationLine {
    use OperationKind::*;
    let (kind, text, danger) = match operation {
        "fs_list" => (List, "List the contents of a folder".into(), false),
        "fs_stat" => (Stat, "View file attributes".into(), false),
        "fs_read" => (Read, "Read a file".into(), false),
        "fs_write" => (Write, "Write a file".into(), false),
        "fs_patch" => (Edit, "Edit a file".into(), false),
        "fs_mkdir" => (CreateFolder, "Create a folder".into(), false),
        "fs_move" => (Move, "Move or rename a file or folder".into(), false),
        "fs_delete" => (
            Delete,
            match scope_parameter {
                Some(RECURSIVE) => "Delete a folder and everything in it",
                Some("Empty directory only") => "Delete an empty folder",
                _ => "Delete a file",
            }
            .into(),
            true,
        ),
        "fs_chmod" => (Permissions, "Change permissions".into(), false),
        "transfer_upload" => (Upload, "Upload to the server".into(), false),
        "transfer_download" => (Download, "Download from the server".into(), false),
        "exec_command" => (Command, "Run a command".into(), false),
        other if other.starts_with("Connect via SSH") => {
            (Connect, "Open an SSH connection".into(), false)
        }
        other => (Other, escape_approval_value(other).into_owned(), false),
    };
    OperationLine { kind, text, danger }
}

/// A saved or temporary approval scope, decoded for display.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ScopeParts {
    pub paths: Vec<String>,
    pub command: Option<String>,
    pub parameter: Option<String>,
}

/// Decodes `exact:[paths, command, parameter]` (see `ApprovalPreview::scoped_rule`).
/// Other scopes are kept as a single path.
pub fn decode_scope(scope: &str) -> ScopeParts {
    scope
        .strip_prefix("exact:")
        .and_then(|json| {
            serde_json::from_str::<(Vec<String>, Option<String>, Option<String>)>(json).ok()
        })
        .map_or_else(
            || ScopeParts {
                paths: vec![scope.to_owned()],
                ..ScopeParts::default()
            },
            |(paths, command, parameter)| ScopeParts {
                paths,
                command,
                parameter: parameter.map(|parameter| match parameter.as_str() {
                    LEGACY_RECURSIVE => RECURSIVE.into(),
                    _ => parameter,
                }),
            },
        )
}

/// One readable line for a scope: the command, or the paths and parameter.
pub fn scope_label(scope: &str) -> String {
    let parts = decode_scope(scope);
    parts.command.unwrap_or_else(|| {
        parts
            .paths
            .into_iter()
            .chain(parts.parameter)
            .collect::<Vec<_>>()
            .join(" · ")
    })
}

fn escape_approval_value(value: &str) -> Cow<'_, str> {
    let needs_escape = |ch: char| {
        ch.is_control()
            || matches!(ch,
                '\\' | '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
            )
    };
    if !value.chars().any(needs_escape) {
        return Cow::Borrowed(value);
    }
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        if ch == '\\' {
            escaped.push_str("\\\\");
        } else if needs_escape(ch) {
            escaped.extend(ch.escape_unicode());
        } else {
            escaped.push(ch);
        }
    }
    Cow::Owned(escaped)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Tone {
    Neutral,
    Success,
    Warning,
    Danger,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiffLine {
    Header,
    Added,
    Removed,
    Context,
}

pub fn classify_diff_line(line: &str) -> DiffLine {
    match line {
        "--- original" | "+++ proposed" => DiffLine::Header,
        _ if line.starts_with("@@") => DiffLine::Header,
        _ if line.starts_with('+') => DiffLine::Added,
        _ if line.starts_with('-') => DiffLine::Removed,
        _ => DiffLine::Context,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Change {
    Add,
    Remove,
    Update,
    Replace,
}

impl Change {
    pub fn label(self) -> &'static str {
        match self {
            Self::Add => "Add",
            Self::Remove => "Remove",
            Self::Update => "Update Path",
            Self::Replace => "Replace",
        }
    }

    pub fn pending(self) -> (&'static str, Tone) {
        match self {
            Self::Add => ("Will Add", Tone::Success),
            Self::Remove => ("Will Remove", Tone::Warning),
            Self::Update => ("Will Update", Tone::Warning),
            Self::Replace => ("Will Replace", Tone::Danger),
        }
    }

    pub fn summary(self, path: &str) -> String {
        match self {
            Self::Add => format!("Add the Vela entry to {path}."),
            Self::Remove => format!("Remove the Vela entry from {path}."),
            Self::Update => format!("Update the Vela executable path in {path}."),
            Self::Replace => format!("Replace the Vela entry in {path}."),
        }
    }

    pub fn run(
        self,
        id: HarnessId,
        env: &HarnessEnv,
        command: &VelaCommand,
        dry_run: bool,
    ) -> Result<ChangeReport, HarnessError> {
        let options = InstallOptions {
            dry_run,
            force: self == Self::Replace,
        };
        match self {
            Self::Remove => harness::uninstall(id, env, command, &options),
            _ => harness::install(id, env, command, &options),
        }
    }
}

pub struct HarnessRow<'a> {
    pub label: &'static str,
    pub tone: Tone,
    pub action: Option<Change>,
    pub path: Option<&'a Path>,
    pub detail: Option<String>,
    pub snippet: Option<&'a str>,
}

pub fn harness_row(status: &HarnessStatus) -> HarnessRow<'_> {
    use Change::*;
    use Tone::*;
    let (label, tone, action, path, detail, snippet) = match status {
        HarnessStatus::NotDetected => (
            "Not Found",
            Neutral,
            None,
            None,
            Some("Vela couldn’t find this agent on your computer.".into()),
            None,
        ),
        HarnessStatus::Detected {
            config_path, entry, ..
        } => {
            let (label, tone, action, detail) = match entry {
                EntryState::Installed => ("Configured", Success, Remove, None),
                EntryState::NotInstalled => ("Detected", Neutral, Add, None),
                EntryState::Outdated { found } => (
                    "Update Available",
                    Warning,
                    Update,
                    Some(format!("Previous executable: {found}")),
                ),
                EntryState::Conflict { found } => (
                    "Conflict",
                    Warning,
                    Replace,
                    Some(format!("In use by: {found}")),
                ),
            };
            (
                label,
                tone,
                Some(action),
                Some(config_path.as_path()),
                detail,
                None,
            )
        }
        HarnessStatus::ManualRequired {
            config_path,
            reason,
            snippet,
        } => (
            "Manual Setup",
            Warning,
            None,
            Some(config_path.as_path()),
            Some(reason.clone()),
            Some(snippet.as_str()),
        ),
        HarnessStatus::Malformed { config_path, error } => (
            "Invalid File",
            Danger,
            None,
            Some(config_path.as_path()),
            Some(sanitize(error)),
            None,
        ),
        HarnessStatus::Unreadable { config_path, .. } => (
            "Unreadable",
            Danger,
            None,
            Some(config_path.as_path()),
            None,
            None,
        ),
    };
    HarnessRow {
        label,
        tone,
        action,
        path,
        detail,
        snippet,
    }
}

fn sanitize(error: &str) -> String {
    error
        .chars()
        .filter(|ch| !ch.is_control())
        .take(220)
        .collect()
}

/// What applying a change to each harness led to.
pub type HarnessResults = HashMap<HarnessId, (String, Tone)>;

#[derive(Clone)]
pub struct HarnessScan {
    pub env: HarnessEnv,
    pub command: VelaCommand,
    pub statuses: Vec<(HarnessId, HarnessStatus)>,
    pub development_program: bool,
}

impl HarnessScan {
    pub fn load(env: HarnessEnv) -> io::Result<Self> {
        let command = VelaCommand::current()?;
        let statuses = harness::detect_all(&env, &command);
        let development_program = Self::development_program(command.program());
        Ok(Self {
            env,
            command,
            statuses,
            development_program,
        })
    }

    /// The dry run of one change: its diff, or what stands in for it. Blocks.
    pub fn preview(&self, id: HarnessId, action: Change) -> String {
        action.run(id, &self.env, &self.command, true).map_or_else(
            |error| harness_error(&error),
            |report| {
                if report.diff.is_empty() {
                    "The configuration already includes this change.".into()
                } else {
                    report.diff
                }
            },
        )
    }

    /// Makes the marked changes and detects every harness again. A harness that
    /// changed since this scan is left alone. Blocks.
    pub fn apply(self, pending: Vec<(HarnessId, Change)>) -> (HarnessResults, Self) {
        let results = pending
            .into_iter()
            .map(|(id, action)| {
                let observed = harness::detect(id, &self.env, &self.command);
                let result = match self.statuses.iter().find(|(candidate, _)| *candidate == id) {
                    Some((_, before)) if *before == observed => {
                        action.run(id, &self.env, &self.command, false)
                    }
                    _ => Err(HarnessError::ConcurrentModification {
                        config_path: harness_row(&observed)
                            .path
                            .unwrap_or(self.command.program())
                            .to_owned(),
                    }),
                };
                (id, harness_result(result, &self))
            })
            .collect();
        let statuses = harness::detect_all(&self.env, &self.command);
        (results, Self { statuses, ..self })
    }

    pub fn connected_summary(&self) -> String {
        let installed: Vec<_> = self
            .statuses
            .iter()
            .filter(|(_, status)| {
                matches!(
                    status,
                    HarnessStatus::Detected {
                        entry: EntryState::Installed,
                        ..
                    }
                )
            })
            .map(|(id, _)| id.display_name())
            .collect();
        if installed.is_empty() {
            "No agents configured".into()
        } else {
            format!("{} connected", installed.join(", "))
        }
    }

    pub fn detected_count(&self) -> usize {
        self.statuses
            .iter()
            .filter(|(_, status)| *status != HarnessStatus::NotDetected)
            .count()
    }

    pub fn display_path(&self, path: &Path) -> String {
        path.strip_prefix(&self.env.home).map_or_else(
            |_| path.display().to_string(),
            |suffix| Path::new("~").join(suffix).display().to_string(),
        )
    }

    fn development_program(path: &Path) -> bool {
        path.starts_with("/tmp")
            || cfg!(windows) && path.starts_with(std::env::temp_dir())
            || path.starts_with("/private/tmp")
            || path.components().any(|part| part.as_os_str() == "target")
            || std::env::var_os("CARGO_TARGET_DIR").is_some_and(|dir| path.starts_with(dir))
            || path.parent().is_some_and(|bin| {
                bin.file_name()
                    .is_some_and(|name| name == "debug" || name == "release")
                    && (bin.join(".fingerprint").is_dir() || bin.join(".cargo-lock").is_file())
            })
    }
}

#[derive(Default)]
pub struct PendingChanges(HashMap<HarnessId, Change>);

impl PendingChanges {
    pub fn get(&self, id: HarnessId) -> Option<Change> {
        self.0.get(&id).copied()
    }

    pub fn toggle(&mut self, id: HarnessId, action: Change) {
        if self.0.remove(&id).is_none() {
            self.0.insert(id, action);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn can_apply(&self, busy: bool) -> bool {
        !busy && !self.0.is_empty()
    }

    pub fn ordered(&self) -> Vec<(HarnessId, Change)> {
        HarnessId::ALL
            .into_iter()
            .filter_map(|id| self.get(id).map(|action| (id, action)))
            .collect()
    }
}

pub fn harness_result(
    result: Result<ChangeReport, HarnessError>,
    scan: &HarnessScan,
) -> (String, Tone) {
    use harness::Action;
    match result {
        Ok(report) => {
            let action = match report.action {
                Action::Created => "Added",
                Action::Updated => "Updated",
                Action::Removed => "Removed",
                Action::AlreadyUpToDate => "Already configured",
                Action::NothingToRemove => "Already removed",
            };
            let text = report.backup.map_or_else(
                || action.to_owned(),
                |path| format!("{action} · Backup: {}", scan.display_path(&path)),
            );
            (text, Tone::Success)
        }
        Err(error) => (harness_error(&error), Tone::Danger),
    }
}

pub fn harness_error(error: &HarnessError) -> String {
    if matches!(error, HarnessError::ConcurrentModification { .. }) {
        "The configuration file changed. Check again before applying changes.".into()
    } else {
        sanitize(&error.to_string())
    }
}

pub fn permission_save_hint(
    blocked: Option<&'static str>,
    pending_pattern: bool,
    changed: bool,
) -> Option<&'static str> {
    if pending_pattern {
        Some("Click Add or press Enter to include the pattern before saving.")
    } else if let Some(reason) = blocked {
        Some(reason)
    } else if !changed {
        Some("No changes to save.")
    } else {
        None
    }
}

pub fn valid_notes(notes: &str) -> bool {
    !notes.chars().any(char::is_control)
}

pub fn availability_allowed(availability: ServerAvailability, auth: &Auth) -> bool {
    availability != ServerAvailability::Headless || matches!(auth, Auth::Agent { .. })
}

pub fn server_permission_issue(
    config: &McpConfig,
    policy: &ServerMcpPolicy,
    auth: Option<&Auth>,
    notes: &str,
    initial_notes: Option<&str>,
) -> Option<&'static str> {
    let Some(auth) = auth else {
        return Some("This server no longer exists.");
    };
    if !availability_allowed(policy.availability, auth) {
        Some("Unattended access requires an SSH key.")
    } else if presets::resolve_profile(config, &policy.profile_id).is_none() {
        Some("Choose an existing profile before saving.")
    } else if !valid_notes(notes) && (!notes.trim().is_empty()).then_some(notes) != initial_notes {
        Some("Notes can’t contain control characters.")
    } else {
        None
    }
}

pub fn decision_label(decision: Decision) -> &'static str {
    match decision {
        Decision::Allow => "Allow",
        Decision::Ask => "Ask",
        Decision::Deny => "Deny",
    }
}

pub fn decision_tone(decision: Decision) -> Tone {
    match decision {
        Decision::Allow => Tone::Success,
        Decision::Ask => Tone::Warning,
        Decision::Deny => Tone::Danger,
    }
}

pub fn simulation_tone(decision: &vela_mcp::PolicyDecision) -> Tone {
    if decision.outcome == Decision::Allow && decision.matched_rule == "allow_except_denylist" {
        Tone::Warning
    } else {
        decision_tone(decision.outcome)
    }
}

pub fn exec_label(mode: ExecMode) -> &'static str {
    match mode {
        ExecMode::Disabled => "Deny",
        ExecMode::AllowlistOnly => "Listed Commands Only",
        ExecMode::Allowlist => "Allow Listed, Ask for Others",
        ExecMode::AskAll => "Always Ask",
        ExecMode::AllowExceptDenylist => "Allow Except Blocked Commands",
    }
}

pub fn profile_summary(profile: &PermissionProfile) -> [String; 5] {
    presets::PermissionCategory::ALL.map(|category| {
        let state = match category.summary(profile, profile.exec_mode, profile.sudo) {
            Some(Decision::Allow) => "allowed",
            Some(Decision::Ask) => "asks first",
            Some(Decision::Deny) => "never",
            None => "mixed",
        };
        format!("{} · {state}", category.label())
    })
}

pub fn profile_usage(config: &McpConfig, id: &str) -> usize {
    config
        .servers
        .values()
        .filter(|policy| policy.profile_id == id)
        .count()
}

pub fn rollback_limits(
    file: &str,
    total: &str,
    hours: &str,
    enabled: bool,
) -> Option<RollbackConfig> {
    let bytes = |value: &str| {
        value
            .trim()
            .parse::<u64>()
            .ok()?
            .checked_mul(1024 * 1024)
            .filter(|&bytes| bytes <= i64::MAX as u64)
    };
    let max_file_bytes = bytes(file)?;
    let max_total_bytes = bytes(total)?;
    let retention_hours = hours.trim().parse::<u32>().ok()?.into();
    (max_file_bytes > 0 && max_file_bytes <= max_total_bytes && retention_hours > 0).then_some(
        RollbackConfig {
            enabled,
            max_file_bytes,
            max_total_bytes,
            retention_hours,
        },
    )
}

/// What the MCP button in a server's header says.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum McpHeaderStatus {
    Profile(String),
    GloballyOff,
    ServerOff,
    ProfileUnavailable,
    ConfigUnavailable,
}

impl McpHeaderStatus {
    pub fn for_server(config: Option<&McpConfig>, id: &str) -> Self {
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

    pub fn is_visible(&self) -> bool {
        !matches!(self, Self::GloballyOff)
    }

    pub fn label(&self) -> &str {
        match self {
            Self::Profile(name) => name,
            _ => "Off",
        }
    }

    pub fn button_label(&self) -> String {
        format!("MCP: {}", self.label())
    }

    pub fn is_off(&self) -> bool {
        !matches!(self, Self::Profile(_))
    }

    pub fn tooltip(&self) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;
    use vela_mcp::{EvalContext, PolicyEngine, path::valid_scope_pattern};

    fn target(label: Option<&'static str>, value: &str) -> TargetLine {
        TargetLine {
            label,
            value: value.into(),
        }
    }

    fn preview(operation: &str, paths: &[&str]) -> ApprovalPreview {
        ApprovalPreview {
            operation: operation.into(),
            paths: paths.iter().map(|path| (*path).into()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn approval_upload_labels_local_source_and_remote_destination() {
        let request = preview("transfer_upload", &["/home/local/a", "/srv/a"]);
        let text = approval_text(&request, "HomeAssistant");
        assert_eq!(
            text.targets,
            [
                target(Some("From"), "/home/local/a"),
                target(Some("To"), "/srv/a")
            ]
        );
        assert_eq!(
            text.tooltip_lines,
            ["From (local): /home/local/a", "To (HomeAssistant): /srv/a"]
        );
    }

    #[test]
    fn approval_download_labels_remote_source_and_local_destination() {
        let request = preview("transfer_download", &["/srv/a", "/home/local/a"]);
        let text = approval_text(&request, "HomeAssistant");
        assert_eq!(
            text.targets,
            [
                target(Some("From"), "/srv/a"),
                target(Some("To"), "/home/local/a")
            ]
        );
        assert_eq!(
            text.tooltip_lines,
            ["From (HomeAssistant): /srv/a", "To (local): /home/local/a"]
        );
    }

    #[test]
    fn approval_move_labels_both_paths() {
        let request = preview("fs_move", &["/srv/old", "/srv/new"]);
        let text = approval_text(&request, "HomeAssistant");
        assert_eq!(
            text.targets,
            [
                target(Some("From"), "/srv/old"),
                target(Some("To"), "/srv/new")
            ]
        );
        assert_eq!(text.tooltip_lines, ["From: /srv/old", "To: /srv/new"]);
    }

    #[test]
    fn approval_with_one_path_displays_that_path() {
        let request = preview("fs_read", &["/srv/data.toml"]);
        let text = approval_text(&request, "HomeAssistant");
        assert_eq!(text.targets, [target(None, "/srv/data.toml")]);
        assert_eq!(text.tooltip_lines, ["/srv/data.toml"]);
    }

    #[test]
    fn approval_exec_displays_effective_command_and_optional_working_directory() {
        let command = "cd -- '/srv/config' && cat config.toml";
        let mut request = preview("exec_command", &["/srv/config"]);
        request.command = Some(command.into());
        let text = approval_text(&request, "HomeAssistant");
        assert_eq!(text.targets, [target(Some("In"), "/srv/config")]);
        assert_eq!(
            text.tooltip_lines,
            [command, "Working directory: /srv/config"]
        );
        request.paths.clear();
        assert_eq!(
            approval_text(&request, "HomeAssistant").tooltip_lines,
            [command]
        );
    }

    #[test]
    fn approval_escapes_bidi_controls_line_breaks_and_literal_backslashes() {
        let path = "/srv/\u{061c}\u{200e}\u{200f}\u{202a}\u{202b}\u{202c}\u{202d}\u{202e}\u{2066}\u{2067}\u{2068}\u{2069}\n\r\t\u{009b}\u{2028}\u{2029}\\name";
        let escaped = r"/srv/\u{61c}\u{200e}\u{200f}\u{202a}\u{202b}\u{202c}\u{202d}\u{202e}\u{2066}\u{2067}\u{2068}\u{2069}\u{a}\u{d}\u{9}\u{9b}\u{2028}\u{2029}\\name";
        let request = preview("fs_write", &[path]);
        let text = approval_text(&request, "HomeAssistant");
        assert_eq!(text.targets, [target(None, escaped)]);
        assert_eq!(text.tooltip_lines, [escaped]);

        let mut request = preview("exec_command", &[]);
        request.command = Some("echo ok\n\u{202e}echo second\x1b".into());
        let escaped = r"echo ok\u{a}\u{202e}echo second\u{1b}";
        let text = approval_text(&request, "HomeAssistant");
        assert!(text.targets.is_empty());
        assert_eq!(text.tooltip_lines, [escaped]);
        assert_eq!(text.command.as_deref(), Some(escaped));
    }

    #[test]
    fn approval_keeps_long_paths_complete_in_tooltip() {
        let local = format!("/home/{}first.tar", "archives/".repeat(400));
        let remote = format!("/srv/{}last.tar", "backups/".repeat(400));
        let request = preview("transfer_upload", &[&local, &remote]);
        let text = approval_text(&request, "HomeAssistant");
        assert!(text.targets.iter().all(|line| line.value.ends_with('…')));
        assert_eq!(
            text.tooltip_lines,
            [
                format!("From (local): {local}"),
                format!("To (HomeAssistant): {remote}")
            ]
        );
    }

    #[test]
    fn operations_are_explained_in_plain_language() {
        let line = |operation, parameter| operation_line(operation, parameter);
        assert_eq!(line("fs_write", None).text, "Write a file");
        assert_eq!(line("fs_write", None).kind, OperationKind::Write);
        assert_eq!(line("fs_patch", None).kind, OperationKind::Edit);
        assert_eq!(line("exec_command", None).kind, OperationKind::Command);
        assert_eq!(line("transfer_upload", None).kind, OperationKind::Upload);
        assert_eq!(
            line("transfer_download", None).kind,
            OperationKind::Download
        );
        assert_eq!(line("fs_move", None).kind, OperationKind::Move);
        assert_eq!(
            line("Connect via SSH · fs_list", None).kind,
            OperationKind::Connect
        );
        assert!(!line("fs_read", None).danger);
        let delete = line("fs_delete", None);
        assert!(delete.danger);
        assert_eq!(delete.text, "Delete a file");
        assert_eq!(
            line("fs_delete", Some(RECURSIVE)).text,
            "Delete a folder and everything in it"
        );
        assert_eq!(
            line("fs_delete", Some("Empty directory only")).text,
            "Delete an empty folder"
        );
        let unknown = line("future\ntool", None);
        assert_eq!(unknown.kind, OperationKind::Other);
        assert_eq!(unknown.text, "future\\u{a}tool");
    }

    #[test]
    fn exact_scopes_decode_into_readable_parts() {
        let upload = format!(
            "exact:{}",
            serde_json::json!([["/home/a", "/srv/a"], null, null])
        );
        assert_eq!(
            decode_scope(&upload),
            ScopeParts {
                paths: vec!["/home/a".into(), "/srv/a".into()],
                ..Default::default()
            }
        );
        assert_eq!(scope_label(&upload), "/home/a · /srv/a");
        let command = format!(
            "exact:{}",
            serde_json::json!([["/srv"], "nginx -t && ls", null])
        );
        assert_eq!(scope_label(&command), "nginx -t && ls");
        // Vela 0.2.1 and earlier saved "recursivo".
        for parameter in [RECURSIVE, LEGACY_RECURSIVE] {
            let delete = format!(
                "exact:{}",
                serde_json::json!([["/srv/old"], null, parameter])
            );
            assert_eq!(decode_scope(&delete).parameter.as_deref(), Some(RECURSIVE));
            assert_eq!(scope_label(&delete), "/srv/old · recursive");
        }
        assert_eq!(scope_label("/srv/legacy"), "/srv/legacy");
        assert_eq!(scope_label("exact:not json"), "exact:not json");
    }

    #[test]
    fn classifies_unified_diff_lines_for_display() {
        use DiffLine::*;

        let diff =
            "--- original\r\n+++ proposed\r\n@@ -1,2 +1,2 @@\r\n-old\r\n+  new\r\n +context\r\n";
        assert_eq!(
            diff.lines().map(classify_diff_line).collect::<Vec<_>>(),
            [Header, Header, Header, Removed, Added, Context],
        );
    }

    #[test]
    fn readonly_summary_reflects_the_preset_without_changing_permissions() {
        assert_eq!(
            profile_summary(&presets::readonly_profile()),
            [
                "Look around · allowed",
                "Change files · never",
                "Delete & permissions · never",
                "Other commands · never",
                "sudo · never"
            ]
        );
    }

    #[test]
    fn server_save_reports_disallowed_availability_and_missing_profile() {
        let config = McpConfig::default();
        let mut policy = ServerMcpPolicy {
            availability: ServerAvailability::Headless,
            profile_id: "missing".into(),
            ..ServerMcpPolicy::default()
        };
        let auth = Some(&Auth::Password);
        assert_eq!(
            server_permission_issue(&config, &policy, auth, "", None),
            Some("Unattended access requires an SSH key.")
        );
        policy.availability = ServerAvailability::ConnectedOnly;
        assert_eq!(
            server_permission_issue(&config, &policy, auth, "", None),
            Some("Choose an existing profile before saving.")
        );
        policy.profile_id = "readonly".into();
        assert_eq!(
            server_permission_issue(&config, &policy, auth, "", None),
            None
        );
    }

    #[test]
    fn harness_summary_lists_only_configured_agents() {
        let installed = HarnessStatus::Detected {
            config_path: "/fixture/config".into(),
            config_exists: true,
            entry: EntryState::Installed,
        };
        let mut scan = HarnessScan {
            env: HarnessEnv::isolated("/fixture".into(), harness::TargetOs::Linux),
            command: VelaCommand::current().unwrap(),
            statuses: vec![(HarnessId::Codex, installed.clone())],
            development_program: true,
        };
        assert_eq!(scan.connected_summary(), "Codex connected");
        scan.statuses.push((HarnessId::Cursor, installed));
        assert_eq!(scan.connected_summary(), "Codex, Cursor connected");
    }

    #[test]
    fn permission_save_explains_pending_patterns_and_other_blockers() {
        assert_eq!(
            permission_save_hint(None, true, true),
            Some("Click Add or press Enter to include the pattern before saving.")
        );
        let missing = "The selected profile no longer exists.";
        assert_eq!(
            permission_save_hint(Some(missing), false, true),
            Some(missing)
        );
        assert_eq!(
            permission_save_hint(None, false, false),
            Some("No changes to save.")
        );
        assert_eq!(permission_save_hint(None, false, true), None);
    }

    #[test]
    fn each_harness_status_exposes_only_its_applicable_action() {
        let path = Path::new("/fixture/config");
        for (entry, label, action, tone, detail) in [
            (
                EntryState::Installed,
                "Configured",
                Change::Remove,
                Tone::Success,
                None,
            ),
            (
                EntryState::NotInstalled,
                "Detected",
                Change::Add,
                Tone::Neutral,
                None,
            ),
            (
                EntryState::Outdated {
                    found: "/old/vela".into(),
                },
                "Update Available",
                Change::Update,
                Tone::Warning,
                Some("Previous executable: /old/vela"),
            ),
            (
                EntryState::Conflict {
                    found: "url: example.test".into(),
                },
                "Conflict",
                Change::Replace,
                Tone::Warning,
                Some("In use by: url: example.test"),
            ),
        ] {
            let status = HarnessStatus::Detected {
                config_path: path.into(),
                config_exists: true,
                entry,
            };
            let row = harness_row(&status);
            assert_eq!(
                (
                    row.label,
                    row.action,
                    row.tone,
                    row.path,
                    row.detail.as_deref()
                ),
                (label, Some(action), tone, Some(path), detail)
            );
        }
        for (status, label, tone, detail, snippet) in [
            (
                HarnessStatus::NotDetected,
                "Not Found",
                Tone::Neutral,
                Some("Vela couldn’t find this agent on your computer."),
                None,
            ),
            (
                HarnessStatus::Malformed {
                    config_path: path.into(),
                    error: "Error\r\n".into(),
                },
                "Invalid File",
                Tone::Danger,
                Some("Error"),
                None,
            ),
            (
                HarnessStatus::Unreadable {
                    config_path: path.into(),
                    error: "Permission denied".into(),
                },
                "Unreadable",
                Tone::Danger,
                None,
                None,
            ),
            (
                HarnessStatus::ManualRequired {
                    config_path: path.into(),
                    reason: "Two files found".into(),
                    snippet: "snippet".into(),
                },
                "Manual Setup",
                Tone::Warning,
                Some("Two files found"),
                Some("snippet"),
            ),
        ] {
            let row = harness_row(&status);
            assert_eq!(
                (
                    row.label,
                    row.tone,
                    row.detail.as_deref(),
                    row.snippet,
                    row.action
                ),
                (label, tone, detail, snippet, None)
            );
        }
    }

    #[test]
    fn pending_changes_toggle_and_apply_in_harness_order() {
        let mut pending = PendingChanges::default();
        assert!(!pending.can_apply(false));
        pending.toggle(HarnessId::Cursor, Change::Remove);
        pending.toggle(HarnessId::ClaudeCode, Change::Add);
        pending.toggle(HarnessId::Antigravity, Change::Update);
        pending.toggle(HarnessId::Antigravity, Change::Update);
        assert_eq!(pending.len(), 2);
        assert!(pending.can_apply(false));
        assert!(!pending.can_apply(true));
        assert_eq!(
            pending.ordered(),
            [
                (HarnessId::ClaudeCode, Change::Add),
                (HarnessId::Cursor, Change::Remove)
            ]
        );
        assert!(pending.can_apply(false));
    }

    #[test]
    fn validates_patterns_notes_and_rollback_limits() {
        for pattern in ["/srv/**", "**/.secret", "/foo?.txt", "/a/with space"] {
            assert!(valid_scope_pattern(pattern, false));
        }
        for pattern in ["", "abc", "/../../x", "~/remote/**", "/null\0byte"] {
            assert!(!valid_scope_pattern(pattern, false));
        }
        assert!(valid_scope_pattern("~/local/**", true));
        assert!(valid_notes("Production · read-only"));
        assert!(!valid_notes("notas\0"));
        assert!(!valid_notes("a\nb"));
        assert!(rollback_limits("25", "100", "24", true).is_some());
        assert!(rollback_limits("100", "25", "24", true).is_none());
        assert!(rollback_limits("a", "25", "0", true).is_none());
    }

    #[test]
    fn availability_and_identity_inherit_conservative_defaults() {
        let mut config = McpConfig::default();
        let mut policy = ServerMcpPolicy::default();
        assert_eq!(policy.availability, ServerAvailability::Disabled);
        assert!(policy.hides_identity(&config));
        config.hide_server_identity = false;
        assert!(!policy.hides_identity(&config));
        policy.hide_server_identity = Some(true);
        assert!(policy.hides_identity(&config));
        policy.hide_server_identity = Some(false);
        config.hide_server_identity = true;
        assert!(!policy.hides_identity(&config));
        assert!(!availability_allowed(
            ServerAvailability::Headless,
            &Auth::Password
        ));
        assert!(availability_allowed(
            ServerAvailability::OnDemandAsk,
            &Auth::Password
        ));
        assert!(availability_allowed(
            ServerAvailability::Headless,
            &Auth::Agent {
                identity_pub: "/fixture/key.pub".into(),
                agent_socket: None,
            }
        ));
    }

    #[test]
    fn profile_summary_and_usage_are_derived_from_effective_values() {
        let mut profile = presets::readonly_profile();
        let original = profile_summary(&profile);
        profile.fs_read = Decision::Deny;
        assert_ne!(original, profile_summary(&profile));
        assert_eq!(profile_summary(&profile)[0], "Look around · mixed");
        let mut config = McpConfig::default();
        assert_eq!(profile_usage(&config, &profile.id), 0);
        config
            .servers
            .insert("test".into(), ServerMcpPolicy::default());
        assert_eq!(profile_usage(&config, &profile.id), 1);
    }

    #[test]
    fn simulator_distinguishes_profiles_from_servers_and_prioritizes_denies() {
        let mut config = McpConfig::default();
        let mut profile = presets::readonly_profile();
        profile.default_allowed_remote_paths = vec!["/srv/**".into()];
        config.profiles.push(profile);
        config.servers.insert(
            "readonly".into(),
            ServerMcpPolicy {
                denied_remote_paths: vec!["/srv/private/**".into()],
                ..Default::default()
            },
        );
        let engine = PolicyEngine::new(config);
        for (server, target, input, outcome) in [
            (
                false,
                "readonly",
                "fs_read /srv/private/data",
                Decision::Allow,
            ),
            (
                true,
                "readonly",
                "fs_read /srv/private/data",
                Decision::Deny,
            ),
            (true, "readonly", "fs_read /srv/data", Decision::Allow),
            (
                false,
                "readonly",
                "fs_read /var/log/nginx.log",
                Decision::Deny,
            ),
            (false, "development", "exec uname -a", Decision::Allow),
            (false, "readonly", "fs_read /srv/.env", Decision::Deny),
            (false, "readonly", "fs_read", Decision::Deny),
        ] {
            let decision = engine.simulate_target(target, server, input, &EvalContext::default());
            assert_eq!(decision.outcome, outcome, "{input}: {decision:?}");
        }
        let invalid = engine.simulate_target("readonly", false, "exec", &EvalContext::default());
        assert_eq!(invalid.matched_rule, "unknown_simulated_input");
        let deny = engine.simulate_target(
            "readonly",
            true,
            "fs_read /srv/private/data",
            &EvalContext::default(),
        );
        assert_eq!(deny.matched_rule, "/srv/private/**");
    }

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
}
