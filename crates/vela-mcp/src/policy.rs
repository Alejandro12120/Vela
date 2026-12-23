//! The unified policy engine, introspection for the agent, and the simulator.

use std::{path::PathBuf, time::SystemTime};

use serde::{Deserialize, Serialize};

use crate::{
    command::{self, CommandWarning},
    config::{Decision, HeadlessAskBehavior, McpConfig, ServerAvailability, ServerMcpPolicy},
    jit::JitGrants,
    path::{self, PathAccess},
    presets::{self, PermissionProfile},
};

/// Every MCP action available in v1.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum McpAction {
    ListServers,
    DescribePermissions {
        server_id: String,
    },
    GetUiContext {
        server_id: String,
    },
    ConnectOnDemand {
        server_id: String,
    },
    FsList {
        server_id: String,
        path: String,
        canonical_path: Option<String>,
    },
    FsStat {
        server_id: String,
        path: String,
        canonical_path: Option<String>,
    },
    FsRead {
        server_id: String,
        path: String,
        canonical_path: Option<String>,
    },
    FsWrite {
        server_id: String,
        path: String,
        canonical_path: Option<String>,
        size: Option<u64>,
    },
    FsPatch {
        server_id: String,
        path: String,
        canonical_path: Option<String>,
        size: Option<u64>,
    },
    FsMkdir {
        server_id: String,
        path: String,
        canonical_path: Option<String>,
    },
    FsMove {
        server_id: String,
        from: String,
        from_canonical_path: Option<String>,
        to: String,
        to_canonical_path: Option<String>,
    },
    FsDelete {
        server_id: String,
        path: String,
        canonical_path: Option<String>,
    },
    FsChmod {
        server_id: String,
        path: String,
        canonical_path: Option<String>,
    },
    TransferUpload {
        server_id: String,
        local_path: String,
        local_canonical_path: Option<String>,
        remote_path: String,
        remote_canonical_path: Option<String>,
        size: Option<u64>,
    },
    TransferDownload {
        server_id: String,
        local_path: String,
        local_canonical_path: Option<String>,
        remote_path: String,
        remote_canonical_path: Option<String>,
        size: Option<u64>,
    },
    ExecCommand {
        server_id: String,
        command: String,
    },
}

impl McpAction {
    pub fn server_id(&self) -> Option<&str> {
        match self {
            Self::ListServers => None,
            Self::DescribePermissions { server_id }
            | Self::GetUiContext { server_id }
            | Self::ConnectOnDemand { server_id }
            | Self::FsList { server_id, .. }
            | Self::FsStat { server_id, .. }
            | Self::FsRead { server_id, .. }
            | Self::FsWrite { server_id, .. }
            | Self::FsPatch { server_id, .. }
            | Self::FsMkdir { server_id, .. }
            | Self::FsMove { server_id, .. }
            | Self::FsDelete { server_id, .. }
            | Self::FsChmod { server_id, .. }
            | Self::TransferUpload { server_id, .. }
            | Self::TransferDownload { server_id, .. }
            | Self::ExecCommand { server_id, .. } => Some(server_id),
        }
    }

    /// The operation's stable name, also used in temporary permissions.
    pub fn operation_name(&self) -> &'static str {
        match self {
            Self::ListServers => "list_servers",
            Self::DescribePermissions { .. } => "describe_permissions",
            Self::GetUiContext { .. } => "get_ui_context",
            Self::ConnectOnDemand { .. } => "connect_on_demand",
            Self::FsList { .. } => "fs_list",
            Self::FsStat { .. } => "fs_stat",
            Self::FsRead { .. } => "fs_read",
            Self::FsWrite { .. } => "fs_write",
            Self::FsPatch { .. } => "fs_patch",
            Self::FsMkdir { .. } => "fs_mkdir",
            Self::FsMove { .. } => "fs_move",
            Self::FsDelete { .. } => "fs_delete",
            Self::FsChmod { .. } => "fs_chmod",
            Self::TransferUpload { .. } => "transfer_upload",
            Self::TransferDownload { .. } => "transfer_download",
            Self::ExecCommand { .. } => "exec_command",
        }
    }

    fn path_targets(&self) -> Vec<PathTarget<'_>> {
        match self {
            Self::FsList {
                path,
                canonical_path,
                ..
            }
            | Self::FsStat {
                path,
                canonical_path,
                ..
            }
            | Self::FsRead {
                path,
                canonical_path,
                ..
            }
            | Self::FsWrite {
                path,
                canonical_path,
                ..
            }
            | Self::FsPatch {
                path,
                canonical_path,
                ..
            }
            | Self::FsMkdir {
                path,
                canonical_path,
                ..
            }
            | Self::FsDelete {
                path,
                canonical_path,
                ..
            }
            | Self::FsChmod {
                path,
                canonical_path,
                ..
            } => vec![PathTarget {
                requested: path,
                canonical: canonical_path.as_deref(),
                local: false,
            }],
            Self::FsMove {
                from,
                from_canonical_path,
                to,
                to_canonical_path,
                ..
            } => vec![
                PathTarget {
                    requested: from,
                    canonical: from_canonical_path.as_deref(),
                    local: false,
                },
                PathTarget {
                    requested: to,
                    canonical: to_canonical_path.as_deref(),
                    local: false,
                },
            ],
            Self::TransferUpload {
                local_path,
                local_canonical_path,
                remote_path,
                remote_canonical_path,
                ..
            } => vec![
                PathTarget {
                    requested: local_path,
                    canonical: local_canonical_path.as_deref(),
                    local: true,
                },
                PathTarget {
                    requested: remote_path,
                    canonical: remote_canonical_path.as_deref(),
                    local: false,
                },
            ],
            Self::TransferDownload {
                local_path,
                local_canonical_path,
                remote_path,
                remote_canonical_path,
                ..
            } => vec![
                PathTarget {
                    requested: remote_path,
                    canonical: remote_canonical_path.as_deref(),
                    local: false,
                },
                PathTarget {
                    requested: local_path,
                    canonical: local_canonical_path.as_deref(),
                    local: true,
                },
            ],
            _ => Vec::new(),
        }
    }

    fn touches_edits(&self) -> bool {
        matches!(
            self,
            Self::FsWrite { .. }
                | Self::FsPatch { .. }
                | Self::FsDelete { .. }
                | Self::FsMove { .. }
                | Self::TransferUpload { .. }
        )
    }
}

struct PathTarget<'a> {
    requested: &'a str,
    canonical: Option<&'a str>,
    local: bool,
}

/// Normalizes a temporary grant's scope the same way paths are normalized.
fn normalized_scope(value: &str, home: Option<&std::path::Path>, local: bool) -> Option<String> {
    let value = if cfg!(windows) && local {
        value.replace('\\', "/")
    } else {
        value.to_owned()
    };
    let expanded = path::expand_tilde(&value, home)?;
    if cfg!(windows) && local {
        path::normalize_windows_local(&expanded).ok()
    } else {
        path::normalize_lexical(&expanded).ok()
    }
}

/// A grant on a path can't be used through a symlink that points at another
/// one: when the canonical path is known, the grant must match both.
fn scoped_allow_for_target(
    jit: &JitGrants,
    server_id: &str,
    operation: &str,
    target: &PathTarget<'_>,
    ctx: &EvalContext,
) -> bool {
    let Some(requested) = normalized_scope(target.requested, ctx.home_dir.as_deref(), target.local)
    else {
        return false;
    };
    let granted_scope = |scope: &str| {
        normalized_scope(scope, ctx.home_dir.as_deref(), target.local).as_deref()
            == Some(requested.as_str())
    };
    if !jit.any_scoped_allow(server_id, operation, ctx.now, granted_scope) {
        return false;
    }
    if let Some(canonical) = target.canonical {
        let Some(canonical) = normalized_scope(canonical, ctx.home_dir.as_deref(), target.local)
        else {
            return false;
        };
        let granted_canonical = |scope: &str| {
            normalized_scope(scope, ctx.home_dir.as_deref(), target.local).as_deref()
                == Some(canonical.as_str())
        };
        if !jit.any_scoped_allow(server_id, operation, ctx.now, granted_canonical) {
            return false;
        }
    }
    true
}

fn profile_decision(profile: &PermissionProfile, action: &McpAction) -> (Decision, String, String) {
    match profile.decision_for(action.operation_name()) {
        Some(base) => (
            base,
            action.operation_name().to_owned(),
            match base {
                Decision::Allow => "The profile allows this operation.".to_owned(),
                Decision::Ask => "This operation requires approval.".to_owned(),
                Decision::Deny => {
                    let category = match action {
                        McpAction::FsWrite { .. }
                        | McpAction::FsPatch { .. }
                        | McpAction::FsMkdir { .. }
                        | McpAction::FsMove { .. }
                        | McpAction::TransferUpload { .. } => "changing files",
                        McpAction::FsDelete { .. } | McpAction::FsChmod { .. } => {
                            "deleting files or changing permissions"
                        }
                        _ => "browsing or reading files",
                    };
                    format!("{} doesn't allow {category} on this server.", profile.name)
                }
            },
        ),
        None => (
            Decision::Deny,
            "unsupported_action".to_owned(),
            "This version doesn’t support the action.".to_owned(),
        ),
    }
}

/// State of the environment that affects a decision.
#[derive(Clone, Debug)]
pub struct EvalContext {
    pub server_connected: bool,
    pub vela_gui_open: bool,
    pub open_in_edits_dirty: bool,
    pub home_dir: Option<PathBuf>,
    pub vela_config_dir: Option<PathBuf>,
    pub now: SystemTime,
}

impl Default for EvalContext {
    fn default() -> Self {
        Self {
            server_connected: true,
            vela_gui_open: true,
            open_in_edits_dirty: false,
            home_dir: std::env::home_dir(),
            vela_config_dir: None,
            now: SystemTime::now(),
        }
    }
}

/// Non-blocking warnings shown beside a decision.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum PolicyWarning {
    OutOfScopePath { path: String, reason: String },
    EditsConflict,
    Command(CommandWarning),
    FileExceedsRollbackLimit { size: u64, max_bytes: u64 },
}

/// A decision of the policy engine.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PolicyDecision {
    pub outcome: Decision,
    pub matched_rule: String,
    pub reason: String,
    pub warnings: Vec<PolicyWarning>,
    pub requires_launch_vela: bool,
}

impl PolicyDecision {
    fn new(outcome: Decision, matched_rule: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            outcome,
            matched_rule: matched_rule.into(),
            reason: reason.into(),
            warnings: Vec::new(),
            requires_launch_vela: false,
        }
    }
}

/// A server's real identity, which can be hidden from the agent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ServerIdentity {
    pub host: String,
    pub port: u16,
    pub user: String,
}

/// What the MCP agent is told about a server.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentServerInfo {
    pub id: String,
    pub alias: Option<String>,
    pub notes: Option<String>,
    pub availability: ServerAvailability,
    pub connected: bool,
    pub effective_profile: String,
    pub level_name: String,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub user: Option<String>,
}

/// The policy engine: configuration, profiles, path scopes and temporary
/// permissions.
#[derive(Clone, Debug)]
pub struct PolicyEngine {
    config: McpConfig,
    jit: JitGrants,
}

impl PolicyEngine {
    pub fn new(config: McpConfig) -> Self {
        Self {
            config,
            jit: JitGrants::new(),
        }
    }

    pub fn with_jit(config: McpConfig, jit: JitGrants) -> Self {
        Self { config, jit }
    }

    pub fn config(&self) -> &McpConfig {
        &self.config
    }

    pub fn config_mut(&mut self) -> &mut McpConfig {
        &mut self.config
    }

    pub fn jit_mut(&mut self) -> &mut JitGrants {
        &mut self.jit
    }

    /// A server's effective remote scopes: its configured profile, the server's
    /// rules and the critical denylist. Also used while walking the tree, so
    /// denied paths are neither listed nor crossed.
    pub fn effective_remote_path_scopes(&self, server_id: &str) -> (Vec<String>, Vec<String>) {
        let policy = self
            .config
            .servers
            .get(server_id)
            .cloned()
            .unwrap_or_default();
        let profile =
            presets::resolve_profile(&self.config, &policy.profile_id).unwrap_or_default();
        let denied = path_scopes(&profile, &policy, true);
        let allowed = path_scopes(&profile, &policy, false);
        (allowed.remote, denied.remote)
    }

    /// Evaluates the action without the canonical data of an earlier approval.
    pub fn evaluate(&self, action: &McpAction, ctx: &EvalContext) -> PolicyDecision {
        self.finish_evaluation(
            self.evaluate_base_scoped(action, ctx, None, None),
            ctx,
            None,
        )
    }

    pub(crate) fn evaluate_with_preview(
        &self,
        action: &McpAction,
        ctx: &EvalContext,
        preview: &crate::executor::ApprovalPreview,
    ) -> PolicyDecision {
        debug_assert!(action.server_id().unwrap_or("") == preview.server_id);
        let result = self.evaluate_base_scoped(action, ctx, Some(preview), None);
        self.finish_evaluation(result, ctx, Some(preview))
    }

    pub(crate) fn evaluate_exec_base(
        &self,
        action: &McpAction,
        ctx: &EvalContext,
        cwd: Option<&str>,
    ) -> PolicyDecision {
        self.evaluate_base_scoped(action, ctx, None, cwd)
    }

    pub(crate) fn evaluate_working_directory(
        &self,
        action: &McpAction,
        ctx: &EvalContext,
        preview: &crate::executor::ApprovalPreview,
    ) -> PolicyDecision {
        self.evaluate_base_scoped(action, ctx, Some(preview), None)
    }

    fn evaluate_base_scoped(
        &self,
        action: &McpAction,
        ctx: &EvalContext,
        preview: Option<&crate::executor::ApprovalPreview>,
        cwd: Option<&str>,
    ) -> PolicyDecision {
        if !self.config.enabled {
            return PolicyDecision::new(
                Decision::Deny,
                "mcp_disabled",
                "The local MCP server is off.",
            );
        }

        let server_id = action.server_id();
        let policy = server_id
            .and_then(|id| self.config.servers.get(id))
            .cloned()
            .unwrap_or_default();

        if matches!(action, McpAction::GetUiContext { .. }) {
            if !self.config.share_ui_context {
                return PolicyDecision::new(
                    Decision::Deny,
                    "ui_context_disabled",
                    "Vela isn’t sharing the active folder.",
                );
            }
            if policy.availability == ServerAvailability::Disabled {
                return PolicyDecision::new(
                    Decision::Deny,
                    "server_disabled",
                    "The server is unavailable to this agent.",
                );
            }
            return PolicyDecision::new(
                Decision::Allow,
                "ui_context_allowed",
                "The active folder is available to agents.",
            );
        }

        if action.touches_edits() && ctx.open_in_edits_dirty {
            let mut decision = PolicyDecision::new(
                Decision::Deny,
                "edits_conflict",
                "Some edits haven’t been uploaded.",
            );
            decision.warnings.push(PolicyWarning::EditsConflict);
            return decision;
        }

        // Global actions (ListServers) have no server policy: only the general
        // `enabled` switch applies. `DescribePermissions` reads only local
        // metadata: it doesn't open SSH, so it doesn't depend on the server
        // being connected.
        let has_server = server_id.is_some();
        let is_metadata = matches!(action, McpAction::DescribePermissions { .. });
        if has_server && policy.availability == ServerAvailability::Disabled {
            return PolicyDecision::new(
                Decision::Deny,
                "server_disabled",
                "The server is unavailable to this agent.",
            );
        }
        if has_server
            && !is_metadata
            && policy.availability == ServerAvailability::ConnectedOnly
            && !ctx.server_connected
        {
            return PolicyDecision::new(
                Decision::Deny,
                "server_disconnected",
                "The server isn’t connected.",
            );
        }
        let availability_ask = has_server
            && !is_metadata
            && policy.availability == ServerAvailability::OnDemandAsk
            && !ctx.server_connected;

        let mut decision = Decision::Allow;
        let mut matched_rule: String;
        let mut reason: String;
        let mut warnings = Vec::new();

        let profile_id = &policy.profile_id;
        let profile = match presets::resolve_profile(&self.config, profile_id) {
            Some(profile) => profile,
            None => {
                return PolicyDecision::new(
                    Decision::Deny,
                    "unknown_profile",
                    format!("The profile “{profile_id}” doesn’t exist."),
                );
            }
        };

        match action {
            McpAction::ListServers | McpAction::DescribePermissions { .. } => {
                matched_rule = "info_allowed".to_owned();
                reason = "The agent can access this information.".to_owned();
            }
            McpAction::ConnectOnDemand { .. } => {
                matched_rule = "connect_on_demand".to_owned();
                reason = "The agent can open an on-demand connection.".to_owned();
            }
            McpAction::ExecCommand { command, .. } => {
                let mode = policy.exec_mode.unwrap_or(profile.exec_mode);
                let sudo = match policy.sudo.unwrap_or(profile.sudo) {
                    Decision::Allow if !ctx.vela_gui_open => Decision::Ask,
                    decision => decision,
                };
                let mut allowed = profile.allowed_commands.clone();
                allowed.extend(policy.allowed_commands.iter().cloned());
                let mut denied = profile.denied_commands.clone();
                denied.extend(policy.denied_commands.iter().cloned());
                let paths = path_scopes(&profile, &policy, true);
                let check = command::evaluate_command(
                    command,
                    command::CommandPolicy {
                        mode,
                        allowed: &allowed,
                        denied: &denied,
                        sudo,
                        checks: profile.checks_for(mode),
                        denied_paths: &paths.remote,
                        cwd,
                    },
                );
                decision = check.outcome;
                matched_rule = check.matched_rule;
                reason = match matched_rule.as_str() {
                    "not_allowlisted" | "shell_operator" | "exec_disabled"
                        if decision == Decision::Deny =>
                    {
                        let mut reason = format!(
                            "{} doesn't allow other commands on this server.",
                            profile.name
                        );
                        if profile.checks_for(mode) == Decision::Allow {
                            reason.push_str(" Checks like df, du, ps aux, systemctl status and journalctl are allowed.");
                        }
                        reason
                    }
                    "sudo_denied" => format!("{} doesn't allow sudo on this server.", profile.name),
                    "check_denied" => {
                        format!("{} doesn't allow checks on this server.", profile.name)
                    }
                    _ => check.reason,
                };
                warnings.extend(check.warnings.into_iter().map(PolicyWarning::Command));
            }
            McpAction::FsWrite { size, .. } | McpAction::FsPatch { size, .. } => {
                (decision, matched_rule, reason) = profile_decision(&profile, action);
                if self.config.rollback.enabled
                    && (*size).is_some_and(|size| size > self.config.rollback.max_file_bytes)
                {
                    warnings.push(PolicyWarning::FileExceedsRollbackLimit {
                        size: (*size).unwrap(),
                        max_bytes: self.config.rollback.max_file_bytes,
                    });
                }
            }
            _ => {
                (decision, matched_rule, reason) = profile_decision(&profile, action);
            }
        }

        // An on-demand connection can never turn a profile's permission into
        // direct access: it always needs approval first.
        if availability_ask && decision == Decision::Allow {
            decision = Decision::Ask;
            matched_rule = "on_demand_ask".to_owned();
            reason = "Vela will connect to the server after approval.".to_owned();
        }

        if decision != Decision::Deny {
            let approved_rule = preview.and_then(|preview| preview.scoped_rule());
            let saved = preview.is_some_and(|preview| preview.is_saved_in(&policy.scoped_rules));
            let grant = approved_rule.as_ref().is_some_and(|rule| {
                self.jit.has_scoped_allow(
                    server_id.unwrap_or(""),
                    &rule.operation,
                    &rule.scope,
                    ctx.now,
                )
            });
            let denied_paths = path_scopes(&profile, &policy, true);
            let allowed_paths = path_scopes(&profile, &policy, false);
            for target in action.path_targets() {
                let access = if target.local {
                    path::check_local_path(
                        target.requested,
                        target.canonical,
                        ctx.home_dir.as_deref(),
                        ctx.vela_config_dir.as_deref(),
                        &allowed_paths.local,
                    )
                } else {
                    path::check_remote_path(
                        target.requested,
                        target.canonical,
                        &allowed_paths.remote,
                        &denied_paths.remote,
                    )
                };
                match access {
                    PathAccess::Denied { matched_rule: rule } => {
                        decision = Decision::Deny;
                        matched_rule = rule;
                        reason = "The policy blocks one of the paths.".to_owned();
                        break;
                    }
                    PathAccess::OutsideScope { reason: why } => {
                        let scoped = scoped_allow_for_target(
                            &self.jit,
                            server_id.unwrap_or(""),
                            action.operation_name(),
                            &target,
                            ctx,
                        );
                        if !target.local && !(scoped || saved || grant) {
                            decision = Decision::Deny;
                            matched_rule = "outside_shared_folders".into();
                            reason = if allowed_paths.remote.is_empty() {
                                "This path is outside the folders shared with agents on this server. No folders are shared.".into()
                            } else {
                                format!(
                                    "This path is outside the folders shared with agents on this server: {}.",
                                    allowed_paths.remote.join(", ")
                                )
                            };
                            break;
                        }
                        if target.local && !scoped {
                            warnings.push(PolicyWarning::OutOfScopePath {
                                path: target.requested.to_owned(),
                                reason: why,
                            });
                            if decision == Decision::Allow {
                                decision = Decision::Ask;
                                matched_rule = "out_of_scope_path".to_owned();
                                reason = "The path is outside the allowed folders.".to_owned();
                            }
                        }
                    }
                    PathAccess::Allowed { .. } => {}
                }
            }
        }

        // Temporary grants can only turn an `Ask` into `Allow`: they never
        // bypass a `Deny`, an Edits conflict or the approval an on-demand
        // connection requires.
        if decision == Decision::Ask && !availability_ask && !ctx.open_in_edits_dirty {
            let server = server_id.unwrap_or("");
            let operation = action.operation_name();
            let granted = match action {
                McpAction::ExecCommand { command, .. } => {
                    self.jit
                        .has_scoped_allow(server, operation, command.trim(), ctx.now)
                }
                _ => {
                    let targets = action.path_targets();
                    !targets.is_empty()
                        && targets.iter().all(|target| {
                            scoped_allow_for_target(&self.jit, server, operation, target, ctx)
                        })
                }
            };
            if granted {
                decision = Decision::Allow;
                matched_rule = "jit_scoped_allow".to_owned();
                reason = "Temporary access allows this operation.".to_owned();
            }
        }

        PolicyDecision {
            outcome: decision,
            matched_rule,
            reason,
            warnings,
            requires_launch_vela: false,
        }
    }

    // The canonical preview keeps the approval's parameters, such as a
    // command's cwd or a recursive delete.
    pub(crate) fn finish_evaluation(
        &self,
        mut result: PolicyDecision,
        ctx: &EvalContext,
        preview: Option<&crate::executor::ApprovalPreview>,
    ) -> PolicyDecision {
        if result.outcome == Decision::Ask
            && (ctx.vela_gui_open
                || !result
                    .warnings
                    .contains(&PolicyWarning::Command(CommandWarning::ContainsSudo)))
            && let Some(preview) = preview
            && let Some(policy) = self.config.servers.get(&preview.server_id)
            && (ctx.server_connected || policy.availability != ServerAvailability::OnDemandAsk)
            && let Some(rule) = preview.scoped_rule()
        {
            if preview.is_saved_in(&policy.scoped_rules) {
                result.outcome = Decision::Allow;
                result.matched_rule = "saved_scoped_allow".to_owned();
                result.reason = "A saved rule allows this operation.".to_owned();
            } else if self.jit.has_scoped_allow(
                &preview.server_id,
                &rule.operation,
                &rule.scope,
                ctx.now,
            ) {
                result.outcome = Decision::Allow;
                result.matched_rule = "jit_scoped_allow".to_owned();
                result.reason = "Temporary access allows this operation.".to_owned();
            }
        }
        if result.outcome == Decision::Ask && !ctx.vela_gui_open {
            match self.config.headless_ask {
                HeadlessAskBehavior::Deny => {
                    result.outcome = Decision::Deny;
                    result.matched_rule = "headless_fail_closed".to_owned();
                    result.reason = "This operation requires approval in Vela.".to_owned();
                }
                HeadlessAskBehavior::OpenVela => {
                    result.requires_launch_vela = true;
                }
            }
        }
        result
    }

    /// Describes a server to the agent, hiding its identity when required.
    pub fn describe_server_for_agent(
        &self,
        server_id: &str,
        identity: &ServerIdentity,
        connected: bool,
    ) -> Option<AgentServerInfo> {
        let policy = self.config.servers.get(server_id)?;
        if !self.config.enabled || policy.availability == ServerAvailability::Disabled {
            return None;
        }
        let hide = policy.hides_identity(&self.config);
        Some(AgentServerInfo {
            id: server_id.to_owned(),
            alias: policy.alias.clone(),
            notes: policy.notes.clone(),
            availability: policy.availability,
            connected,
            effective_profile: policy.profile_id.clone(),
            level_name: presets::resolve_profile(&self.config, &policy.profile_id)
                .map_or_else(|| policy.profile_id.clone(), |profile| profile.name),
            host: (!hide).then(|| identity.host.clone()),
            port: (!hide).then_some(identity.port),
            user: (!hide).then(|| identity.user.clone()),
        })
    }

    /// Simulates a simple entry of the Settings panel, such as `fs_read
    /// /etc/nginx/.env` or `exec sudo nginx -t`.
    ///
    /// The simulator assumes a connected server with the interface open, so it
    /// shows the profile's decision and not the global block at startup.
    pub fn simulate(&self, profile_or_server: &str, input: &str) -> PolicyDecision {
        let context = EvalContext {
            home_dir: std::env::home_dir(),
            ..EvalContext::default()
        };
        let is_server = self.config.servers.contains_key(profile_or_server);
        self.simulate_target(profile_or_server, is_server, input, &context)
    }

    /// Previews rules without connections or filesystem access.
    pub fn simulate_target(
        &self,
        target: &str,
        is_server: bool,
        input: &str,
        context: &EvalContext,
    ) -> PolicyDecision {
        let input = input.trim();
        let (operation, arguments) = match input.split_once(char::is_whitespace) {
            Some((operation, arguments)) => (operation, arguments.trim()),
            None => (input, ""),
        };
        let mut config = self.config.clone();
        config.enabled = true;
        let server_id = if is_server {
            let policy = config.servers.entry(target.to_owned()).or_default();
            // Settings must be able to preview the rules of a disabled server
            // before enabling it.
            if policy.availability == ServerAvailability::Disabled {
                policy.availability = ServerAvailability::ConnectedOnly;
            }
            target.to_owned()
        } else {
            let id = "__sim__".to_owned();
            config.servers.insert(
                id.clone(),
                ServerMcpPolicy {
                    availability: ServerAvailability::ConnectedOnly,
                    profile_id: target.to_owned(),
                    allowed_remote_paths: presets::resolve_profile(&config, target)
                        .filter(|profile| !profile.default_allowed_remote_paths.is_empty())
                        .map_or_else(
                            || vec!["/**".into()],
                            |profile| profile.default_allowed_remote_paths,
                        ),
                    ..ServerMcpPolicy::default()
                },
            );
            id
        };
        let action = match parse_simulated_action(&server_id, operation, arguments) {
            Some(action) => action,
            None => {
                return PolicyDecision::new(
                    Decision::Deny,
                    "unknown_simulated_input",
                    "Enter a supported tool and its arguments.",
                );
            }
        };
        let ctx = EvalContext {
            server_connected: true,
            vela_gui_open: true,
            open_in_edits_dirty: false,
            ..context.clone()
        };
        PolicyEngine::new(config).evaluate(&action, &ctx)
    }
}

#[derive(Default)]
struct PathScopes {
    remote: Vec<String>,
    local: Vec<String>,
}

fn path_scopes(profile: &PermissionProfile, policy: &ServerMcpPolicy, denied: bool) -> PathScopes {
    if denied {
        PathScopes {
            remote: profile
                .denied_paths()
                .into_iter()
                .chain(policy.denied_remote_paths.iter().cloned())
                .collect(),
            local: Vec::new(),
        }
    } else {
        PathScopes {
            remote: if policy.allowed_remote_paths.is_empty() {
                profile.default_allowed_remote_paths.clone()
            } else {
                policy.allowed_remote_paths.clone()
            },
            local: policy.allowed_local_paths.clone(),
        }
    }
}

fn parse_simulated_action(server_id: &str, operation: &str, arguments: &str) -> Option<McpAction> {
    let id = server_id.to_owned();
    if arguments.is_empty() && (operation.starts_with("fs_") || operation.starts_with("exec")) {
        return None;
    }
    let path = || arguments.to_owned();
    match operation {
        "servers" | "list_servers" => Some(McpAction::ListServers),
        "permissions" | "describe_permissions" => {
            Some(McpAction::DescribePermissions { server_id: id })
        }
        "ui_context" | "get_ui_context" => Some(McpAction::GetUiContext { server_id: id }),
        "connect" | "connect_on_demand" => Some(McpAction::ConnectOnDemand { server_id: id }),
        "fs_list" => Some(McpAction::FsList {
            server_id: id,
            path: path(),
            canonical_path: None,
        }),
        "fs_stat" => Some(McpAction::FsStat {
            server_id: id,
            path: path(),
            canonical_path: None,
        }),
        "fs_read" => Some(McpAction::FsRead {
            server_id: id,
            path: path(),
            canonical_path: None,
        }),
        "fs_write" => Some(McpAction::FsWrite {
            server_id: id,
            path: path(),
            canonical_path: None,
            size: None,
        }),
        "fs_patch" => Some(McpAction::FsPatch {
            server_id: id,
            path: path(),
            canonical_path: None,
            size: None,
        }),
        "fs_mkdir" => Some(McpAction::FsMkdir {
            server_id: id,
            path: path(),
            canonical_path: None,
        }),
        "fs_delete" => Some(McpAction::FsDelete {
            server_id: id,
            path: path(),
            canonical_path: None,
        }),
        "fs_chmod" => Some(McpAction::FsChmod {
            server_id: id,
            path: path(),
            canonical_path: None,
        }),
        "fs_move" => {
            let mut parts = arguments.split_whitespace();
            Some(McpAction::FsMove {
                server_id: id,
                from: parts.next()?.to_owned(),
                from_canonical_path: None,
                to: parts.next()?.to_owned(),
                to_canonical_path: None,
            })
        }
        "transfer_upload" | "transfer_download" => {
            let mut parts = arguments.split_whitespace();
            let local_path = parts.next()?.to_owned();
            let remote_path = parts.next()?.to_owned();
            if operation == "transfer_upload" {
                Some(McpAction::TransferUpload {
                    server_id: id,
                    local_path,
                    local_canonical_path: None,
                    remote_path,
                    remote_canonical_path: None,
                    size: None,
                })
            } else {
                Some(McpAction::TransferDownload {
                    server_id: id,
                    local_path,
                    local_canonical_path: None,
                    remote_path,
                    remote_canonical_path: None,
                    size: None,
                })
            }
        }
        "exec" | "exec_command" => Some(McpAction::ExecCommand {
            server_id: id,
            command: arguments.to_owned(),
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ExecMode;
    use std::time::{Duration, UNIX_EPOCH};

    fn at(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs)
    }

    fn engine(availability: ServerAvailability, profile_id: &str) -> PolicyEngine {
        let mut config = McpConfig {
            enabled: true,
            ..McpConfig::default()
        };
        config.servers.insert(
            "srv".to_owned(),
            ServerMcpPolicy {
                availability,
                profile_id: profile_id.to_owned(),
                alias: Some("Production".to_owned()),
                notes: Some("test server".to_owned()),
                allowed_remote_paths: vec!["/srv/api/**".to_owned()],
                allowed_local_paths: vec!["~/projects/**".to_owned()],
                ..ServerMcpPolicy::default()
            },
        );
        PolicyEngine::new(config)
    }

    const FILE: &str = "/srv/api/app.js";
    const LOCAL: &str = "~/projects/app.js";

    fn read(path: &str) -> McpAction {
        McpAction::FsRead {
            server_id: "srv".to_owned(),
            path: path.to_owned(),
            canonical_path: None,
        }
    }

    /// A read of a path that resolves to another one.
    fn read_link(path: &str, target: &str) -> McpAction {
        McpAction::FsRead {
            server_id: "srv".to_owned(),
            path: path.to_owned(),
            canonical_path: Some(target.to_owned()),
        }
    }

    fn write(path: &str, size: Option<u64>) -> McpAction {
        McpAction::FsWrite {
            server_id: "srv".to_owned(),
            path: path.to_owned(),
            canonical_path: None,
            size,
        }
    }

    fn patch(path: &str, size: Option<u64>) -> McpAction {
        McpAction::FsPatch {
            server_id: "srv".to_owned(),
            path: path.to_owned(),
            canonical_path: None,
            size,
        }
    }

    fn delete(path: &str) -> McpAction {
        McpAction::FsDelete {
            server_id: "srv".to_owned(),
            path: path.to_owned(),
            canonical_path: None,
        }
    }

    fn rename(from: &str, to: &str) -> McpAction {
        McpAction::FsMove {
            server_id: "srv".to_owned(),
            from: from.to_owned(),
            from_canonical_path: None,
            to: to.to_owned(),
            to_canonical_path: None,
        }
    }

    fn upload(local: &str, remote: &str) -> McpAction {
        McpAction::TransferUpload {
            server_id: "srv".to_owned(),
            local_path: local.to_owned(),
            local_canonical_path: None,
            remote_path: remote.to_owned(),
            remote_canonical_path: None,
            size: Some(100),
        }
    }

    fn download(remote: &str, local: &str) -> McpAction {
        McpAction::TransferDownload {
            server_id: "srv".to_owned(),
            local_path: local.to_owned(),
            local_canonical_path: None,
            remote_path: remote.to_owned(),
            remote_canonical_path: None,
            size: None,
        }
    }

    fn exec(command: &str) -> McpAction {
        McpAction::ExecCommand {
            server_id: "srv".to_owned(),
            command: command.to_owned(),
        }
    }

    fn ctx() -> EvalContext {
        EvalContext {
            server_connected: true,
            vela_gui_open: true,
            open_in_edits_dirty: false,
            home_dir: Some(PathBuf::from(if cfg!(windows) {
                "C:/Users/Alice"
            } else {
                "/home/alice"
            })),
            vela_config_dir: Some(PathBuf::from(if cfg!(windows) {
                "C:/Users/Alice/.config/vela"
            } else {
                "/home/alice/.config/vela"
            })),
            now: at(100),
        }
    }

    #[test]
    fn availability_decides_before_the_action() {
        use Decision::{Allow, Ask, Deny};
        use ServerAvailability::{ConnectedOnly, Disabled, Headless, OnDemandAsk};
        let describe = || McpAction::DescribePermissions {
            server_id: "srv".to_owned(),
        };
        let unknown = McpAction::FsRead {
            server_id: "desconocido".to_owned(),
            path: FILE.to_owned(),
            canonical_path: None,
        };
        let on = true;
        let off = false;
        // MCP, availability, connected, action, outcome and rule.
        for (enabled, availability, connected, action, outcome, rule) in [
            (
                off,
                ConnectedOnly,
                on,
                read(FILE),
                Deny,
                Some("mcp_disabled"),
            ),
            (on, Disabled, on, read(FILE), Deny, Some("server_disabled")),
            (
                on,
                ConnectedOnly,
                off,
                read(FILE),
                Deny,
                Some("server_disconnected"),
            ),
            (on, ConnectedOnly, on, read(FILE), Allow, None),
            (on, OnDemandAsk, off, read(FILE), Ask, Some("on_demand_ask")),
            (on, OnDemandAsk, on, read(FILE), Allow, None),
            (on, Headless, off, read(FILE), Allow, None),
            (on, ConnectedOnly, on, unknown, Deny, None),
            // What only gives information needs no connection.
            (
                on,
                ConnectedOnly,
                on,
                McpAction::ListServers,
                Allow,
                Some("info_allowed"),
            ),
            (
                on,
                ConnectedOnly,
                off,
                describe(),
                Allow,
                Some("info_allowed"),
            ),
            (
                on,
                OnDemandAsk,
                off,
                describe(),
                Allow,
                Some("info_allowed"),
            ),
            (on, Disabled, on, describe(), Deny, None),
            (off, ConnectedOnly, on, describe(), Deny, None),
        ] {
            let mut engine = engine(availability, "readonly");
            engine.config_mut().enabled = enabled;
            let mut context = ctx();
            context.server_connected = connected;
            let decision = engine.evaluate(&action, &context);
            let case =
                format!("{availability:?}, MCP {enabled}, connected {connected}: {action:?}");
            assert_eq!(decision.outcome, outcome, "{case}");
            if let Some(rule) = rule {
                assert_eq!(decision.matched_rule, rule, "{case}");
            }
        }
    }

    #[test]
    fn an_edit_with_changes_denies_whatever_would_overwrite_it() {
        let local = if cfg!(windows) {
            "C:/Users/Alice/projects/app.js"
        } else {
            "/home/alice/projects/app.js"
        };
        for (profile, action, clean) in [
            ("development", write(FILE, Some(10)), Decision::Allow),
            ("development", patch(FILE, None), Decision::Allow),
            ("development", delete(FILE), Decision::Ask),
            (
                "development",
                rename("/srv/api/a", "/srv/api/b"),
                Decision::Allow,
            ),
            ("supervised", upload(local, FILE), Decision::Ask),
        ] {
            let engine = engine(ServerAvailability::ConnectedOnly, profile);
            let mut context = ctx();
            assert_eq!(
                engine.evaluate(&action, &context).outcome,
                clean,
                "{action:?}"
            );
            context.open_in_edits_dirty = true;
            let decision = engine.evaluate(&action, &context);
            assert_eq!(decision.outcome, Decision::Deny, "{action:?}");
            assert_eq!(decision.matched_rule, "edits_conflict", "{action:?}");
            assert!(
                decision.warnings.contains(&PolicyWarning::EditsConflict),
                "{action:?}"
            );
        }
    }

    #[test]
    fn a_question_without_vela_open_is_denied_or_opens_vela() {
        let mut engine = engine(ServerAvailability::ConnectedOnly, "supervised");
        let action = write(FILE, Some(12));
        let mut context = ctx();
        context.vela_gui_open = false;
        let decision = engine.evaluate(&action, &context);
        assert_eq!(decision.outcome, Decision::Deny);
        assert_eq!(decision.matched_rule, "headless_fail_closed");
        assert!(!decision.requires_launch_vela);

        engine.config_mut().headless_ask = HeadlessAskBehavior::OpenVela;
        let decision = engine.evaluate(&action, &context);
        assert_eq!(decision.outcome, Decision::Ask);
        assert!(decision.requires_launch_vela);
        context.vela_gui_open = true;
        assert!(!engine.evaluate(&action, &context).requires_launch_vela);
    }

    #[test]
    fn ui_context_requires_sharing_and_enabled_server() {
        let mut policy_engine = engine(ServerAvailability::ConnectedOnly, "readonly");
        let action = McpAction::GetUiContext {
            server_id: "srv".to_owned(),
        };
        assert_eq!(
            policy_engine.evaluate(&action, &ctx()).outcome,
            Decision::Deny
        );
        policy_engine.config_mut().share_ui_context = true;
        assert_eq!(
            policy_engine.evaluate(&action, &ctx()).outcome,
            Decision::Allow
        );
        policy_engine
            .config_mut()
            .servers
            .get_mut("srv")
            .unwrap()
            .availability = ServerAvailability::Disabled;
        assert_eq!(
            policy_engine.evaluate(&action, &ctx()).outcome,
            Decision::Deny
        );
    }

    #[test]
    fn hide_server_identity_global_and_per_server_override() {
        let policy_engine = engine(ServerAvailability::ConnectedOnly, "readonly");
        let identity = ServerIdentity {
            host: "ejemplo.com".to_owned(),
            port: 22,
            user: "root".to_owned(),
        };
        let info = policy_engine
            .describe_server_for_agent("srv", &identity, true)
            .unwrap();
        assert_eq!(info.id, "srv");
        assert_eq!(info.alias.as_deref(), Some("Production"));
        assert_eq!(info.notes.as_deref(), Some("test server"));
        assert_eq!(info.effective_profile, "readonly");
        assert_eq!(info.host, None);
        assert_eq!(info.port, None);
        assert_eq!(info.user, None);

        let mut policy_engine = engine(ServerAvailability::ConnectedOnly, "readonly");
        policy_engine
            .config_mut()
            .servers
            .get_mut("srv")
            .unwrap()
            .hide_server_identity = Some(false);
        let info = policy_engine
            .describe_server_for_agent("srv", &identity, false)
            .unwrap();
        assert_eq!(info.host.as_deref(), Some("ejemplo.com"));
        assert_eq!(info.port, Some(22));
        assert_eq!(info.user.as_deref(), Some("root"));
        assert!(
            policy_engine
                .describe_server_for_agent("other", &identity, false)
                .is_none()
        );
    }

    #[test]
    fn every_path_of_an_action_is_checked() {
        use Decision::{Allow, Deny};
        for (profile, action, outcome) in [
            ("development", rename("/srv/api/a", "/srv/api/b"), Allow),
            ("development", rename("/srv/api/a", "/tmp/b"), Deny),
            ("development", rename("/srv/api/a", "/srv/api/.env"), Deny),
            ("development", upload(LOCAL, FILE), Allow),
            ("development", download(FILE, "~/.ssh/id_rsa"), Deny),
            ("development", upload(LOCAL, "/etc/shadow"), Deny),
            // A path outside the folders doesn't turn a denial into a question.
            ("readonly", delete("/tmp/app.js"), Deny),
            ("readonly", read_link("/srv/api/x", "/etc/shadow"), Deny),
        ] {
            let decision =
                engine(ServerAvailability::ConnectedOnly, profile).evaluate(&action, &ctx());
            assert_eq!(decision.outcome, outcome, "{profile}: {action:?}");
            if action == rename("/srv/api/a", "/tmp/b") {
                assert_eq!(decision.matched_rule, "outside_shared_folders");
                assert!(decision.reason.contains("/srv/api/**"));
            }
        }
    }

    #[test]
    fn a_temporary_approval_covers_exactly_what_it_names() {
        use Decision::{Allow, Ask, Deny};
        const JIT: Option<&str> = Some("jit_scoped_allow");
        // Profile, operation and scope of the approval, action, seconds,
        // outcome and rule.
        for (profile, operation, scope, action, now, outcome, rule) in [
            // The folders of the server don't limit it.
            (
                "readonly",
                "fs_read",
                "/tmp/app.log",
                read("/tmp/app.log"),
                100,
                Allow,
                None,
            ),
            // The path and what it resolves to both have to match.
            (
                "readonly",
                "fs_read",
                "/srv/api/tmp.log",
                read_link("/srv/api/tmp.log", "/var/backups/db.sql"),
                100,
                Deny,
                Some("outside_shared_folders"),
            ),
            (
                "readonly",
                "fs_read",
                "/var/backups/db.sql",
                read_link("/srv/api/tmp.log", "/var/backups/db.sql"),
                100,
                Deny,
                None,
            ),
            (
                "supervised",
                "fs_write",
                "/srv//api/./app.js",
                write(FILE, Some(10)),
                100,
                Allow,
                JIT,
            ),
            // It has ended.
            (
                "supervised",
                "fs_write",
                "/srv//api/./app.js",
                write(FILE, Some(10)),
                900,
                Ask,
                None,
            ),
            (
                "development",
                "exec_command",
                "printf a",
                exec("printf a"),
                100,
                Allow,
                JIT,
            ),
            (
                "development",
                "exec_command",
                "printf a",
                exec("printf b"),
                100,
                Ask,
                None,
            ),
        ] {
            let mut engine = engine(ServerAvailability::ConnectedOnly, profile);
            if outcome == Allow {
                let before = engine.evaluate(&action, &ctx()).outcome;
                assert_ne!(before, Allow, "without approval: {action:?}");
            }
            let jit = engine.jit_mut();
            jit.grant_scoped_allow("srv", operation, scope, at(900));
            let mut context = ctx();
            context.now = at(now);
            let decision = engine.evaluate(&action, &context);
            let case = format!("{operation} {scope} at {now}: {action:?}");
            assert_eq!(decision.outcome, outcome, "{case}");
            if let Some(rule) = rule {
                assert_eq!(decision.matched_rule, rule, "{case}");
            }
        }
    }

    /// Older versions wrote a recursive delete's scope in Spanish.
    #[test]
    fn a_recursive_delete_saved_by_an_older_vela_still_applies() {
        use crate::executor::{ApprovalPreview, RECURSIVE};

        let path = "/srv/api/build";
        let action = McpAction::FsDelete {
            server_id: "srv".into(),
            path: path.into(),
            canonical_path: Some(path.into()),
        };
        let preview = |parameter: Option<&str>| ApprovalPreview {
            server_id: "srv".into(),
            operation: "fs_delete".into(),
            paths: vec![path.into()],
            scope_parameter: parameter.map(Into::into),
            ..Default::default()
        };
        let mut engine = engine(ServerAvailability::ConnectedOnly, "supervised");
        let outcome = |engine: &PolicyEngine, preview: &ApprovalPreview| {
            engine
                .evaluate_with_preview(&action, &ctx(), preview)
                .outcome
        };
        assert_eq!(outcome(&engine, &preview(Some(RECURSIVE))), Decision::Ask);
        let policy = engine.config_mut().servers.get_mut("srv").unwrap();
        policy.scoped_rules = vec![crate::config::ScopedRule {
            operation: "fs_delete".into(),
            scope: format!(r#"exact:[["{path}"],null,"recursivo"]"#),
        }];
        assert_eq!(outcome(&engine, &preview(Some(RECURSIVE))), Decision::Allow);
        // It covers nothing else.
        assert_eq!(outcome(&engine, &preview(None)), Decision::Ask);
        assert_eq!(
            outcome(&engine, &preview(Some("Empty directory only"))),
            Decision::Ask
        );
    }

    #[test]
    fn shared_folders_respect_saved_grants_and_leave_local_paths_as_ask() {
        let mut engine = engine(ServerAvailability::ConnectedOnly, "readonly");
        let remote = "/var/tmp/app.log";
        let action = McpAction::FsRead {
            server_id: "srv".into(),
            path: remote.into(),
            canonical_path: Some(remote.into()),
        };
        let preview = crate::executor::ApprovalPreview {
            server_id: "srv".into(),
            operation: "fs_read".into(),
            paths: vec![remote.into()],
            ..Default::default()
        };
        assert_eq!(
            engine.evaluate(&action, &ctx()).matched_rule,
            "outside_shared_folders"
        );
        let policy = engine.config_mut().servers.get_mut("srv").unwrap();
        policy.scoped_rules.push(preview.scoped_rule().unwrap());
        policy.allowed_local_paths.clear();
        assert_eq!(
            engine
                .evaluate_with_preview(&action, &ctx(), &preview)
                .outcome,
            Decision::Allow
        );
        let download = download("/srv/api/app.log", "~/app.log");
        let result = engine.evaluate(&download, &ctx());
        assert_eq!(result.outcome, Decision::Ask);
        assert_eq!(result.matched_rule, "out_of_scope_path");
    }

    #[test]
    fn levels_evaluate_the_requested_checks_changes_and_elevation() {
        for (id, checks, other, write, delete, sudo) in [
            (
                "readonly",
                Decision::Allow,
                Decision::Deny,
                Decision::Deny,
                Decision::Deny,
                Decision::Deny,
            ),
            (
                "supervised",
                Decision::Allow,
                Decision::Ask,
                Decision::Ask,
                Decision::Ask,
                Decision::Deny,
            ),
            (
                "development",
                Decision::Allow,
                Decision::Ask,
                Decision::Allow,
                Decision::Ask,
                Decision::Ask,
            ),
        ] {
            let engine = engine(ServerAvailability::ConnectedOnly, id);
            for (input, outcome) in [
                ("exec du -sh /var", checks),
                ("exec systemctl restart nginx", other),
                ("fs_write /srv/api/app.js", write),
                ("fs_delete /srv/api/app.js", delete),
                ("exec sudo du -sh /", sudo),
            ] {
                assert_eq!(
                    engine.simulate("srv", input).outcome,
                    outcome,
                    "{id}: {input}"
                );
            }
        }
        let mut engine = engine(ServerAvailability::ConnectedOnly, "readonly");
        engine
            .config_mut()
            .servers
            .get_mut("srv")
            .unwrap()
            .denied_remote_paths
            .push("/var/private/**".into());
        assert_eq!(
            engine.simulate("srv", "exec du /var/private").matched_rule,
            "check_denied_path"
        );
        assert!(
            engine
                .simulate("srv", "exec cat .env")
                .reason
                .starts_with("Read Only doesn't allow other commands")
        );
        assert_eq!(
            engine.simulate("srv", "fs_write /srv/api/a").reason,
            "Read Only doesn't allow changing files on this server."
        );
    }

    #[test]
    fn exec_follows_the_profile_and_what_the_server_overrides() {
        use Decision::{Allow, Ask, Deny};
        for (profile, mode, sudo, command, outcome) in [
            ("readonly", None, None, "systemctl status api", Allow),
            ("readonly", None, None, "sudo nginx -t", Deny),
            ("development", None, Some(Ask), "sudo nginx -t", Ask),
            ("readonly", None, None, "printf hello", Deny),
            (
                "readonly",
                Some(ExecMode::AllowExceptDenylist),
                None,
                "printf hello",
                Allow,
            ),
        ] {
            let mut engine = engine(ServerAvailability::ConnectedOnly, profile);
            let policy = engine.config_mut().servers.get_mut("srv").unwrap();
            policy.exec_mode = mode;
            policy.sudo = sudo;
            let decision = engine.evaluate(&exec(command), &ctx());
            let case = format!("{profile}, {mode:?}, sudo {sudo:?}: {command}");
            assert_eq!(decision.outcome, outcome, "{case}");
            assert_eq!(
                decision
                    .warnings
                    .contains(&PolicyWarning::Command(CommandWarning::ContainsSudo)),
                command.starts_with("sudo"),
                "{case}"
            );
            if outcome == Ask {
                assert_eq!(decision.matched_rule, "sudo_requires_approval", "{case}");
            }
        }
    }

    #[test]
    fn the_simulator_takes_a_profile_or_a_server_even_a_disabled_one() {
        use Decision::{Allow, Ask, Deny};
        let connected = engine(ServerAvailability::ConnectedOnly, "readonly");
        let disabled = engine(ServerAvailability::Disabled, "development");
        assert_eq!(
            disabled.evaluate(&exec("uname -a"), &ctx()).outcome,
            Decision::Deny
        );
        for (engine, target, input, outcome) in [
            (&connected, "readonly", "fs_read /etc/nginx/.env", Deny),
            (&connected, "readonly", "fs_patch /srv/api/app.js", Deny),
            (&connected, "readonly", "exec systemctl status api", Allow),
            (&connected, "development", "exec sudo nginx -t", Ask),
            (&connected, "readonly", "fs_move /srv/api/a /tmp/b", Deny),
            (&connected, "readonly", "nonsense", Deny),
            (&connected, "srv", "exec systemctl status api", Allow),
            (&disabled, "srv", "exec uname -a", Allow),
            (&disabled, "development", "exec uname -a", Allow),
        ] {
            let decision = engine.simulate(target, input);
            assert_eq!(decision.outcome, outcome, "{target}: {input}");
            assert_eq!(
                decision
                    .warnings
                    .contains(&PolicyWarning::Command(CommandWarning::ContainsSudo)),
                input.contains("sudo"),
                "{target}: {input}"
            );
        }
    }

    #[test]
    fn saved_rule_resolves_headless_ask_but_never_overrides_denials() {
        use crate::executor::ApprovalPreview;

        let mut engine = engine(ServerAvailability::Headless, "supervised");
        engine.config_mut().headless_ask = HeadlessAskBehavior::Deny;
        let mut ctx = ctx();
        ctx.vela_gui_open = false;
        let write = |path: &str| McpAction::FsWrite {
            server_id: "srv".into(),
            path: path.into(),
            canonical_path: Some(path.into()),
            size: Some(10),
        };
        let preview = |path: &str| ApprovalPreview {
            operation: "fs_write".into(),
            server_id: "srv".into(),
            paths: vec![path.into()],
            ..Default::default()
        };
        let path = "/srv/api/app.js";
        let evaluate = |engine: &PolicyEngine, context: &EvalContext, path| {
            engine.evaluate_with_preview(&write(path), context, &preview(path))
        };
        assert_eq!(
            evaluate(&engine, &ctx, path).matched_rule,
            "headless_fail_closed"
        );
        engine
            .config_mut()
            .servers
            .get_mut("srv")
            .unwrap()
            .scoped_rules = [path, "/etc/shadow"]
            .map(|path| preview(path).scoped_rule().unwrap())
            .into();

        let decision = evaluate(&engine, &ctx, path);
        assert_eq!(decision.outcome, Decision::Allow);
        assert_eq!(decision.matched_rule, "saved_scoped_allow");
        assert!(!decision.requires_launch_vela);
        assert_eq!(
            evaluate(&engine, &ctx, "/srv/api/other.js").matched_rule,
            "headless_fail_closed"
        );
        let critical = evaluate(&engine, &ctx, "/etc/shadow");
        assert_eq!(critical.outcome, Decision::Deny);
        assert!(critical.matched_rule.contains("/etc/shadow"));

        ctx.open_in_edits_dirty = true;
        let decision = evaluate(&engine, &ctx, path);
        assert_eq!(decision.outcome, Decision::Deny);
        assert_eq!(decision.matched_rule, "edits_conflict");
        ctx.open_in_edits_dirty = false;
        let mut profile = presets::supervised_profile();
        profile.fs_write = Decision::Deny;
        engine.config_mut().profiles.push(profile);
        let decision = evaluate(&engine, &ctx, path);
        assert_eq!(decision.outcome, Decision::Deny);
        assert_eq!(decision.matched_rule, "fs_write");
    }

    #[test]
    fn a_temporary_approval_never_bypasses_a_denial() {
        // Profile, operation and scope of the approval, and the action.
        for (profile, operation, scope, action, dirty) in [
            (
                "development",
                "fs_read",
                "/etc/shadow",
                read("/etc/shadow"),
                false,
            ),
            (
                "development",
                "exec_command",
                "sudo nginx -t",
                exec("sudo nginx -t"),
                false,
            ),
            (
                "development",
                "exec_command",
                "rm -rf /",
                exec("rm -rf /"),
                false,
            ),
            // An edit of the file has changes.
            ("development", "fs_write", FILE, write(FILE, Some(10)), true),
            // The level doesn't allow it.
            (
                "readonly",
                "fs_write",
                "/srv/api/a",
                write("/srv/api/a", None),
                false,
            ),
            (
                "readonly",
                "exec_command",
                "touch /srv/api/a",
                exec("touch /srv/api/a"),
                false,
            ),
        ] {
            let mut engine = engine(ServerAvailability::ConnectedOnly, profile);
            let policy = engine.config_mut().servers.get_mut("srv").unwrap();
            policy.sudo = Some(Decision::Deny);
            let jit = engine.jit_mut();
            jit.grant_scoped_allow("srv", operation, scope, at(900));
            let mut context = ctx();
            context.open_in_edits_dirty = dirty;
            let decision = engine.evaluate(&action, &context);
            assert_eq!(decision.outcome, Decision::Deny, "{profile}: {action:?}");
        }

        // Nor the question to connect.
        let mut on_demand = engine(ServerAvailability::OnDemandAsk, "readonly");
        let jit = on_demand.jit_mut();
        jit.grant_scoped_allow("srv", "fs_read", "/tmp/app.log", at(900));
        let mut disconnected = ctx();
        disconnected.server_connected = false;
        let decision = on_demand.evaluate(&read("/tmp/app.log"), &disconnected);
        assert_eq!(decision.outcome, Decision::Ask);
        assert_eq!(decision.matched_rule, "on_demand_ask");
    }

    #[test]
    fn describe_server_for_agent_hides_disabled_servers() {
        let identity = ServerIdentity {
            host: "ejemplo.com".to_owned(),
            port: 22,
            user: "root".to_owned(),
        };
        let mut policy_engine = engine(ServerAvailability::ConnectedOnly, "readonly");
        assert!(
            policy_engine
                .describe_server_for_agent("srv", &identity, true)
                .is_some()
        );
        policy_engine
            .config_mut()
            .servers
            .get_mut("srv")
            .unwrap()
            .availability = ServerAvailability::Disabled;
        assert!(
            policy_engine
                .describe_server_for_agent("srv", &identity, true)
                .is_none()
        );

        let mut disabled_globally = engine(ServerAvailability::ConnectedOnly, "readonly");
        disabled_globally.config_mut().enabled = false;
        assert!(
            disabled_globally
                .describe_server_for_agent("srv", &identity, true)
                .is_none()
        );
    }

    #[test]
    fn rollback_warns_only_for_large_files_when_enabled() {
        let mut policy_engine = engine(ServerAvailability::ConnectedOnly, "development");
        policy_engine.config_mut().rollback.max_file_bytes = 100;
        let write = |size| write(FILE, Some(size));
        let big = policy_engine.evaluate(&write(101), &ctx());
        assert_eq!(big.outcome, Decision::Allow);
        assert!(
            big.warnings
                .contains(&PolicyWarning::FileExceedsRollbackLimit {
                    size: 101,
                    max_bytes: 100,
                })
        );
        assert!(
            !policy_engine
                .evaluate(&write(100), &ctx())
                .warnings
                .iter()
                .any(|warning| matches!(warning, PolicyWarning::FileExceedsRollbackLimit { .. }))
        );

        policy_engine.config_mut().rollback.enabled = false;
        assert!(
            !policy_engine
                .evaluate(&write(101), &ctx())
                .warnings
                .iter()
                .any(|warning| matches!(warning, PolicyWarning::FileExceedsRollbackLimit { .. }))
        );

        policy_engine.config_mut().rollback.enabled = true;
        let patch = patch(FILE, Some(101));
        assert!(policy_engine.evaluate(&patch, &ctx()).warnings.contains(
            &PolicyWarning::FileExceedsRollbackLimit {
                size: 101,
                max_bytes: 100,
            }
        ));
    }
}
