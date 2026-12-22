//! Runs the v1 MCP tools over `vela-core` sessions.
//!
//! Every tool follows the same order: resolve the real canonical paths, check
//! Edits, evaluate the policy with that context, and only then write or run. An
//! `Ask` answer returns a preview and has no effect; `ApprovedOnce` evaluates
//! the policy again, so a denial or an Edits conflict still blocks the call.

use std::{
    borrow::Cow,
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, SystemTime},
};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use vela_core::{ExecOptions, ExecOutput, Session};

use crate::{
    McpAction, McpConfig, PolicyDecision, PolicyEngine, PolicyWarning, ServerIdentity,
    config::{Decision, ScopedRule},
    patch::{self, PatchError, TextEdit},
    path::{self, PathAccess, glob_match, normalize_lexical},
    rollback::RollbackStore,
};

/// Hard read limit for `fs_read` (512 KiB).
pub const MAX_READ_BYTES: u64 = 512 * 1024;
/// Read limit for patching, independent of the rollback limit. A larger file
/// can't be read, but it can still get a rollback warning.
pub const MAX_PATCH_BYTES: u64 = 32 * 1024 * 1024;
/// Lines returned per page when the agent doesn't ask for a number.
pub const DEFAULT_MAX_LINES: usize = 500;
/// Upper limit of lines per page and of `fs_list` depth.
pub const MAX_LINES: usize = 5000;
pub const MAX_DEPTH: u8 = 5;

/// Failures before the policy is evaluated or while running.
#[derive(Debug, Error)]
pub enum ExecutorError {
    #[error("unknown server: {0}")]
    UnknownServer(String),
    #[error("server {0} has no connected session")]
    NoSession(String),
    #[error("invalid path: {0}")]
    InvalidPath(String),
    #[error("path not found: {0}")]
    NotFound(String),
    #[error("the destination’s parent folder doesn’t exist")]
    DestinationParentMissing,
    #[error("the file is binary: {0}")]
    BinaryFile(String),
    #[error("the file is over the read limit for patching: {0}")]
    FileTooLarge(String),
    #[error("invalid edit: {0}")]
    Patch(#[from] PatchError),
    #[error("no backup has the identifier {0}")]
    SnapshotNotFound(String),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("SSH/SFTP: {0}")]
    Core(#[from] vela_core::Error),
}

/// Approval state of a call the person has already reviewed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ApprovalMode {
    /// An `Ask` decision is returned without running.
    Normal,
    /// The person approved the call: the policy is evaluated again and it runs
    /// only if the result is `Allow` or `Ask`, never `Deny` nor with
    /// `edits_conflict`.
    ApprovedOnce,
}

/// The preview shown to the person before they authorize the action.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct ApprovalPreview {
    pub operation: String,
    pub server_id: String,
    pub paths: Vec<String>,
    pub command: Option<String>,
    pub unified_diff: Option<String>,
    pub warnings: Vec<String>,
    /// The reason the agent sent, kept as is.
    #[serde(default)]
    pub agent_reason: Option<String>,
    /// The policy's reason, separate from the agent's.
    pub reason: String,
    pub matched_rule: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_parameter: Option<String>,
}

/// `scope_parameter` of a delete that takes a folder and everything in it.
pub const RECURSIVE: &str = "recursive";
/// What older versions wrote for [`RECURSIVE`]. Exceptions saved in mcp.toml
/// keep it, and still apply.
pub const LEGACY_RECURSIVE: &str = "recursivo";

impl ApprovalPreview {
    /// Canonical paths and effective command (with its cwd) after evaluation.
    pub fn scoped_rule(&self) -> Option<ScopedRule> {
        self.rule_with(self.scope_parameter.as_deref())
    }

    /// Whether `rules` holds this exact operation, as written now or before.
    pub(crate) fn is_saved_in(&self, rules: &[ScopedRule]) -> bool {
        let saved = |parameter| {
            self.rule_with(parameter)
                .is_some_and(|rule| rules.contains(&rule))
        };
        let parameter = self.scope_parameter.as_deref();
        saved(parameter) || parameter == Some(RECURSIVE) && saved(Some(LEGACY_RECURSIVE))
    }

    fn rule_with(&self, parameter: Option<&str>) -> Option<ScopedRule> {
        if self.paths.is_empty() && self.command.is_none() {
            return None;
        }
        Some(ScopedRule {
            operation: self.operation.clone(),
            // Tagged and structured to keep paths, commands and legacy
            // temporary scopes distinct, even when they contain punctuation.
            scope: format!(
                "exact:{}",
                serde_json::json!([self.paths, self.command, parameter])
            ),
        })
    }
}

/// The result every tool shares.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ToolOutcome<T> {
    Executed(T),
    NeedsApproval {
        decision: PolicyDecision,
        /// Boxed so the preview doesn't inflate the enum.
        preview: Box<ApprovalPreview>,
    },
    Denied(PolicyDecision),
}

impl<T> ToolOutcome<T> {
    pub fn executed(self) -> Option<T> {
        match self {
            Self::Executed(value) => Some(value),
            _ => None,
        }
    }

    pub fn is_denied(&self) -> bool {
        matches!(self, Self::Denied(_))
    }
}

/// What the executor needs from its host process (interface, settings…).
pub trait McpBackend {
    /// Registered servers and their real identity.
    fn list_servers(&self) -> Vec<(String, ServerIdentity)>;
    /// A server's active session, if it is connected.
    fn session(&self, server_id: &str) -> Option<&Session>;
    /// Are there local edits not yet uploaded for this canonical path?
    fn edits_dirty(&self, server_id: &str, canonical_path: &str) -> bool;
    /// The interface's context: `(server_id, current remote path)`.
    fn ui_context(&self) -> Option<(String, String)>;
    /// Is a graphical interface open to answer approvals? Headless, the policy
    /// fails closed.
    fn vela_gui_open(&self) -> bool {
        true
    }
    /// Vela's configuration directory (always blocked for the agent).
    fn vela_config_dir(&self) -> Option<PathBuf>;
    fn home_dir(&self) -> Option<PathBuf> {
        std::env::home_dir()
    }
    /// GUI providers can re-read policy after resolving remote paths and diffs.
    fn live_policy(&self) -> Option<PolicyEngine> {
        None
    }
    fn now(&self) -> SystemTime {
        SystemTime::now()
    }
}

/// The tool executor. It shares `policy` and `rollback` with the interface.
pub struct Executor<B: McpBackend> {
    pub backend: B,
    pub policy: PolicyEngine,
    pub rollback: Arc<RollbackStore>,
    approved: Option<ApprovalPreview>,
}

impl<B: McpBackend> Executor<B> {
    pub fn new(backend: B, config: McpConfig, rollback: Arc<RollbackStore>) -> Self {
        Self::with_policy(backend, PolicyEngine::new(config), rollback)
    }

    pub fn with_policy(backend: B, policy: PolicyEngine, rollback: Arc<RollbackStore>) -> Self {
        Self {
            backend,
            policy,
            rollback,
            approved: None,
        }
    }

    pub fn with_approved_preview(mut self, preview: ApprovalPreview) -> Self {
        self.approved = Some(preview);
        self
    }

    fn policy(&self) -> Cow<'_, PolicyEngine> {
        self.backend
            .live_policy()
            .map_or(Cow::Borrowed(&self.policy), Cow::Owned)
    }

    pub(crate) fn context(&self, server_id: &str, dirty: bool) -> crate::EvalContext {
        crate::EvalContext {
            server_connected: self.backend.session(server_id).is_some(),
            vela_gui_open: self.backend.vela_gui_open(),
            open_in_edits_dirty: dirty,
            home_dir: self.backend.home_dir(),
            vela_config_dir: self.backend.vela_config_dir(),
            now: self.backend.now(),
        }
    }

    fn dirty_for(&self, server_id: &str, paths: &[String]) -> bool {
        paths
            .iter()
            .any(|path| self.backend.edits_dirty(server_id, path))
    }

    fn session(&self, server_id: &str) -> Result<&Session, ExecutorError> {
        self.backend
            .session(server_id)
            .ok_or_else(|| ExecutorError::NoSession(server_id.to_owned()))
    }

    fn gate<T>(
        &self,
        action: &McpAction,
        ctx: &crate::EvalContext,
        mode: ApprovalMode,
        preview: ApprovalPreview,
    ) -> Result<Option<ToolOutcome<T>>, ExecutorError> {
        let decision = self.policy().evaluate_with_preview(action, ctx, &preview);
        self.gate_decision(decision, mode, preview)
    }

    fn gate_decision<T>(
        &self,
        decision: PolicyDecision,
        mode: ApprovalMode,
        mut preview: ApprovalPreview,
    ) -> Result<Option<ToolOutcome<T>>, ExecutorError> {
        let edits_conflict = decision
            .warnings
            .iter()
            .any(|warning| matches!(warning, PolicyWarning::EditsConflict));
        preview.warnings.extend(
            decision
                .warnings
                .iter()
                .map(|warning| format!("{warning:?}")),
        );
        preview.reason = decision.reason.clone();
        preview.matched_rule = decision.matched_rule.clone();
        if decision.outcome == Decision::Deny || edits_conflict {
            return Ok(Some(ToolOutcome::Denied(decision)));
        }
        // Reconfirm if the actual target, diff or risk changed while the
        // person was deciding, even if the current policy would auto-allow.
        let changed = self.approved.as_ref().is_some_and(|approved| {
            approved.operation != preview.operation
                || approved.server_id != preview.server_id
                || approved.paths != preview.paths
                || approved.command != preview.command
                || approved.unified_diff != preview.unified_diff
                || approved.scope_parameter != preview.scope_parameter
                || approved.warnings != preview.warnings
        });
        if changed || (decision.outcome == Decision::Ask && mode == ApprovalMode::Normal) {
            return Ok(Some(ToolOutcome::NeedsApproval {
                decision,
                preview: Box::new(preview),
            }));
        }
        Ok(None)
    }

    fn preview(operation: &str, server_id: &str, paths: &[String]) -> ApprovalPreview {
        ApprovalPreview {
            operation: operation.to_owned(),
            server_id: server_id.to_owned(),
            paths: paths.to_vec(),
            ..ApprovalPreview::default()
        }
    }

    fn expand_local(&self, value: &str) -> Result<PathBuf, ExecutorError> {
        if value.as_bytes().contains(&0) {
            return Err(ExecutorError::InvalidPath(value.to_owned()));
        }
        if value == "~" || (value.starts_with("~/") || cfg!(windows) && value.starts_with("~\\")) {
            let home = self
                .backend
                .home_dir()
                .ok_or_else(|| ExecutorError::InvalidPath(value.to_owned()))?;
            let rest = value
                .strip_prefix("~/")
                .or_else(|| value.strip_prefix("~\\"))
                .unwrap_or("");
            return Ok(home.join(rest));
        }
        Ok(PathBuf::from(value))
    }

    /// The server's real canonical path. If the target doesn't exist yet,
    /// resolves its parent and appends the normalized name without following
    /// symlinks.
    async fn canonical_remote(
        &self,
        session: &Session,
        value: &str,
        must_exist: bool,
    ) -> Result<String, ExecutorError> {
        let normalized = normalize_remote_input(value)
            .map_err(|err| ExecutorError::InvalidPath(format!("{value}: {err}")))?;
        match session.realpath(PathBuf::from(&normalized)).await {
            Ok(path) => return Ok(vela_core::path::remote_text(&path).into_owned()),
            Err(error) if !must_exist && error.io_kind() == Some(io::ErrorKind::NotFound) => {}
            Err(error) => return Err(error.into()),
        }
        let (parent, name) = normalized
            .rsplit_once('/')
            .ok_or_else(|| ExecutorError::InvalidPath(normalized.clone()))?;
        let parent = session
            .realpath(PathBuf::from(if parent.is_empty() { "/" } else { parent }))
            .await?;
        if name.is_empty() || name == "." || name == ".." || name.contains('/') {
            return Err(ExecutorError::InvalidPath(normalized));
        }
        Ok(join_remote(&vela_core::path::remote_text(&parent), name))
    }

    async fn move_destination(session: &Session, value: &str) -> Result<String, ExecutorError> {
        let normalized = normalize_remote_input(value)
            .map_err(|err| ExecutorError::InvalidPath(format!("{value}: {err}")))?;
        if normalized == "/" {
            return Ok(normalized);
        }
        let (parent, name) = normalized.rsplit_once('/').expect("absolute path");
        let parent = PathBuf::from(if parent.is_empty() { "/" } else { parent });
        let parent = session.realpath(parent).await.map_err(destination_parent)?;
        let entry = session
            .stat(parent.clone())
            .await
            .map_err(destination_parent)?;
        if !entry.is_directory() {
            return Err(io::Error::from(io::ErrorKind::NotADirectory).into());
        }
        // Resolve parent symlinks for policy checks, preserving the exact name
        // the rename would create. An existing symlink also occupies that name.
        Ok(join_remote(&vela_core::path::remote_text(&parent), name))
    }

    /// The canonical local path, with the same rule for new targets.
    fn canonical_local(
        &self,
        value: &str,
        must_exist: bool,
    ) -> Result<(String, PathBuf), ExecutorError> {
        let expanded = self.expand_local(value)?;
        if expanded.exists() {
            let canonical = std::fs::canonicalize(&expanded)?;
            return Ok((local_display(&canonical), expanded));
        }
        if must_exist {
            return Err(ExecutorError::NotFound(value.to_owned()));
        }
        let parent = expanded
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .ok_or_else(|| ExecutorError::InvalidPath(value.to_owned()))?;
        let parent =
            std::fs::canonicalize(parent).map_err(|_| ExecutorError::NotFound(value.to_owned()))?;
        let name = expanded
            .file_name()
            .ok_or_else(|| ExecutorError::InvalidPath(value.to_owned()))?;
        Ok((local_display(&parent.join(name)), expanded))
    }

    fn transfer_context(
        &self,
        server_id: &str,
        dirty: bool,
        _canonical_path: &str,
    ) -> crate::EvalContext {
        let mut context = self.context(server_id, dirty);
        // Protect the configured spelling and its real location when Vela's
        // configuration directory itself was reached through a symlink.
        if let Some(dir) = context
            .vela_config_dir
            .as_ref()
            .and_then(|dir| dir.canonicalize().ok())
        {
            context.vela_config_dir = Some(PathBuf::from(local_display(&dir)));
        }
        context
    }

    fn text(bytes: &[u8], path: &str) -> Result<String, ExecutorError> {
        if bytes.contains(&0) || std::str::from_utf8(bytes).is_err() {
            return Err(ExecutorError::BinaryFile(path.to_owned()));
        }
        Ok(String::from_utf8_lossy(bytes).into_owned())
    }

    // 1. list_servers ------------------------------------------------------

    pub fn list_servers(
        &self,
        _input: ListServersInput,
        mode: ApprovalMode,
    ) -> Result<ToolOutcome<Vec<AgentServerSummary>>, ExecutorError> {
        let ctx = self.context("", false);
        let preview = Self::preview("list_servers", "", &[]);
        if let Some(outcome) = self.gate(&McpAction::ListServers, &ctx, mode, preview)? {
            return Ok(outcome);
        }
        let mut servers = Vec::new();
        let policy = self.policy();
        for (id, identity) in self.backend.list_servers() {
            let connected = self.backend.session(&id).is_some();
            if let Some(info) = policy.describe_server_for_agent(&id, &identity, connected) {
                servers.push(info.into());
            }
        }
        Ok(ToolOutcome::Executed(servers))
    }

    // 2. describe_permissions ----------------------------------------------

    pub fn describe_permissions(
        &self,
        input: DescribePermissionsInput,
        mode: ApprovalMode,
    ) -> Result<ToolOutcome<PermissionsInfo>, ExecutorError> {
        let action = McpAction::DescribePermissions {
            server_id: input.server_id.clone(),
        };
        let ctx = self.context(&input.server_id, false);
        let preview = Self::preview(
            "describe_permissions",
            &input.server_id,
            std::slice::from_ref(&input.server_id),
        );
        if let Some(outcome) = self.gate(&action, &ctx, mode, preview)? {
            return Ok(outcome);
        }
        let engine = self.policy();
        let config = engine.config();
        let policy = config
            .servers
            .get(&input.server_id)
            .cloned()
            .unwrap_or_default();
        let identity = self
            .backend
            .list_servers()
            .into_iter()
            .find(|(id, _)| id == &input.server_id)
            .map(|(_, identity)| identity)
            .unwrap_or(ServerIdentity {
                host: String::new(),
                port: 0,
                user: String::new(),
            });
        let info = engine
            .describe_server_for_agent(
                &input.server_id,
                &identity,
                self.backend.session(&input.server_id).is_some(),
            )
            .ok_or_else(|| ExecutorError::UnknownServer(input.server_id.clone()))?;
        let profile = crate::presets::resolve_profile(config, &info.effective_profile)
            .ok_or_else(|| ExecutorError::UnknownServer(info.effective_profile.clone()))?;
        let mut operations = BTreeMap::new();
        for operation in [
            "fs_list",
            "fs_stat",
            "fs_read",
            "fs_write",
            "fs_patch",
            "fs_mkdir",
            "fs_move",
            "fs_delete",
            "fs_chmod",
            "transfer_upload",
            "transfer_download",
        ] {
            if let Some(decision) = profile.decision_for(operation) {
                operations.insert(operation.to_owned(), decision);
            }
        }
        let effective_exec = policy.exec_mode.unwrap_or(profile.exec_mode);
        let effective_sudo = policy.sudo.unwrap_or(profile.sudo);
        let (allowed_remote_paths, denied_remote_paths) =
            engine.effective_remote_path_scopes(&input.server_id);
        let categories = crate::presets::PermissionCategory::ALL
            .into_iter()
            .map(|category| {
                let state = match category.summary(&profile, effective_exec, effective_sudo) {
                    Some(Decision::Allow) => "allow",
                    Some(Decision::Ask) => "ask",
                    Some(Decision::Deny) => "never",
                    None => "mixed",
                };
                (category.label().to_owned(), state.to_owned())
            })
            .collect();
        let allowed_commands =
            merge_unique(profile.allowed_commands.clone(), &policy.allowed_commands);
        let denied_commands =
            merge_unique(profile.denied_commands.clone(), &policy.denied_commands);
        Ok(ToolOutcome::Executed(PermissionsInfo {
            server_id: info.id,
            alias: info.alias,
            notes: info.notes,
            availability: format!("{:?}", info.availability).to_lowercase(),
            connected: info.connected,
            profile_id: info.effective_profile,
            level_name: info.level_name,
            categories,
            check_commands: crate::checks::COMMANDS
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
            operations,
            allowed_remote_paths,
            denied_remote_paths,
            allowed_local_paths: policy.allowed_local_paths,
            allowed_commands,
            denied_commands,
            exec_mode: format!("{effective_exec:?}").to_lowercase(),
            sudo: format!("{effective_sudo:?}").to_lowercase(),
        }))
    }

    // 3. get_ui_context -----------------------------------------------------

    pub fn get_ui_context(
        &self,
        input: GetUiContextInput,
        mode: ApprovalMode,
    ) -> Result<ToolOutcome<UiContext>, ExecutorError> {
        // The open path belongs to the active server, not to whichever one the
        // agent names: check the identity first, then the policy of that real
        // server.
        let (active_server, current_remote_path) = self
            .backend
            .ui_context()
            .ok_or_else(|| ExecutorError::NotFound("interface context".into()))?;
        if let Some(requested) = &input.server_id
            && requested != &active_server
        {
            return Ok(ToolOutcome::Denied(PolicyDecision {
                outcome: Decision::Deny,
                matched_rule: "ui_context_server_mismatch".into(),
                reason: "Another server is active in Vela.".into(),
                warnings: Vec::new(),
                requires_launch_vela: false,
            }));
        }
        let action = McpAction::GetUiContext {
            server_id: active_server.clone(),
        };
        let ctx = self.context(&active_server, false);
        let preview = Self::preview("get_ui_context", &active_server, &[]);
        if let Some(outcome) = self.gate(&action, &ctx, mode, preview)? {
            return Ok(outcome);
        }
        Ok(ToolOutcome::Executed(UiContext {
            server_id: active_server,
            current_remote_path,
        }))
    }

    // 4. fs_list ------------------------------------------------------------

    pub async fn fs_list(
        &self,
        input: FsListInput,
        mode: ApprovalMode,
    ) -> Result<ToolOutcome<FsListOutput>, ExecutorError> {
        let session = self.session(&input.server_id)?;
        let canonical = self.canonical_remote(session, &input.path, true).await?;
        let dirty = self.dirty_for(&input.server_id, std::slice::from_ref(&canonical));
        let action = McpAction::FsList {
            server_id: input.server_id.clone(),
            path: input.path.clone(),
            canonical_path: Some(canonical.clone()),
        };
        let ctx = self.context(&input.server_id, dirty);
        let preview = Self::preview(
            "fs_list",
            &input.server_id,
            std::slice::from_ref(&canonical),
        );
        if let Some(outcome) = self.gate(&action, &ctx, mode, preview)? {
            return Ok(outcome);
        }
        let depth = input.depth.unwrap_or(1).clamp(1, MAX_DEPTH);
        let root = PathBuf::from(&canonical);
        let (allowed, denied) = self.policy().effective_remote_path_scopes(&input.server_id);
        let mut entries = Vec::new();
        collect_entries(
            session,
            &root,
            &root,
            depth,
            &mut entries,
            &allowed,
            &denied,
        )
        .await?;
        if let Some(pattern) = &input.pattern {
            entries.retain(|entry| {
                let full = join_remote(&root.to_string_lossy(), &entry.path);
                glob_match(pattern, &full) || glob_match(pattern, &entry.path)
            });
        }
        Ok(ToolOutcome::Executed(FsListOutput { entries, depth }))
    }

    // 5. fs_stat ------------------------------------------------------------

    pub async fn fs_stat(
        &self,
        input: FsStatInput,
        mode: ApprovalMode,
    ) -> Result<ToolOutcome<FsStatOutput>, ExecutorError> {
        let session = self.session(&input.server_id)?;
        let canonical = self.canonical_remote(session, &input.path, true).await?;
        let dirty = self.dirty_for(&input.server_id, std::slice::from_ref(&canonical));
        let action = McpAction::FsStat {
            server_id: input.server_id.clone(),
            path: input.path.clone(),
            canonical_path: Some(canonical.clone()),
        };
        let ctx = self.context(&input.server_id, dirty);
        let preview = Self::preview(
            "fs_stat",
            &input.server_id,
            std::slice::from_ref(&canonical),
        );
        if let Some(outcome) = self.gate(&action, &ctx, mode, preview)? {
            return Ok(outcome);
        }
        let entry = session.stat(PathBuf::from(&canonical)).await?;
        Ok(ToolOutcome::Executed(FsStatOutput {
            path: canonical,
            kind: entry_kind(&entry),
            is_directory: entry.is_directory(),
            size: entry.size,
            mode: entry.mode,
            mtime_secs: entry.mtime.and_then(system_secs),
        }))
    }

    // 6. fs_read ------------------------------------------------------------

    pub async fn fs_read(
        &self,
        input: FsReadInput,
        mode: ApprovalMode,
    ) -> Result<ToolOutcome<FsReadOutput>, ExecutorError> {
        let session = self.session(&input.server_id)?;
        let canonical = self.canonical_remote(session, &input.path, true).await?;
        let dirty = self.dirty_for(&input.server_id, std::slice::from_ref(&canonical));
        let action = McpAction::FsRead {
            server_id: input.server_id.clone(),
            path: input.path.clone(),
            canonical_path: Some(canonical.clone()),
        };
        let ctx = self.context(&input.server_id, dirty);
        let preview = Self::preview(
            "fs_read",
            &input.server_id,
            std::slice::from_ref(&canonical),
        );
        if let Some(outcome) = self.gate(&action, &ctx, mode, preview)? {
            return Ok(outcome);
        }
        let (bytes, file_truncated) = session
            .read_bytes_limited(PathBuf::from(&canonical), MAX_READ_BYTES)
            .await?;
        let text = Self::text(&bytes, &input.path)?;
        let all_lines: Vec<&str> = text.lines().collect();
        let total_lines = all_lines.len();
        let start_line = input.start_line.unwrap_or(0).min(total_lines);
        let max_lines = input
            .max_lines
            .unwrap_or(DEFAULT_MAX_LINES)
            .clamp(1, MAX_LINES);
        let end_line = start_line.saturating_add(max_lines).min(total_lines);
        let content = all_lines[start_line..end_line].join("\n");
        Ok(ToolOutcome::Executed(FsReadOutput {
            content,
            total_lines,
            start_line,
            returned_lines: end_line - start_line,
            truncated: file_truncated || end_line < total_lines,
        }))
    }

    // 7. fs_write -----------------------------------------------------------

    pub async fn fs_write(
        &self,
        input: FsWriteInput,
        mode: ApprovalMode,
    ) -> Result<ToolOutcome<FileWriteOutput>, ExecutorError> {
        let session = self.session(&input.server_id)?;
        let canonical = self.canonical_remote(session, &input.path, false).await?;
        let dirty = self.dirty_for(&input.server_id, std::slice::from_ref(&canonical));
        let action = McpAction::FsWrite {
            server_id: input.server_id.clone(),
            path: input.path.clone(),
            canonical_path: Some(canonical.clone()),
            size: Some(input.content.len() as u64),
        };
        let ctx = self.context(&input.server_id, dirty);
        let mut preview = Self::preview(
            "fs_write",
            &input.server_id,
            std::slice::from_ref(&canonical),
        );
        let decision = self.policy().evaluate_with_preview(&action, &ctx, &preview);
        if decision.outcome == Decision::Deny {
            return Ok(ToolOutcome::Denied(decision));
        }
        // The original is read only to build the approval diff; the policy has
        // already decided before any access to its contents.
        let original = session
            .stat(PathBuf::from(&canonical))
            .await
            .ok()
            .map(|_| ());
        let previous = match original {
            Some(()) => {
                let limit = self.rollback.config().max_file_bytes;
                Some(
                    session
                        .read_bytes_limited(PathBuf::from(&canonical), limit)
                        .await?,
                )
            }
            None => None,
        };
        let diff = match &previous {
            Some((bytes, _)) => {
                patch::unified_diff(&String::from_utf8_lossy(bytes), &input.content)
            }
            None => patch::unified_diff("", &input.content),
        };
        preview.agent_reason = input.reason.clone();
        preview.unified_diff = Some(diff.clone());
        let dirty = self.dirty_for(&input.server_id, std::slice::from_ref(&canonical));
        let ctx = self.context(&input.server_id, dirty);
        if let Some(outcome) = self.gate(&action, &ctx, mode, preview)? {
            return Ok(outcome);
        }
        let backup_id = match previous {
            Some((bytes, false)) => self
                .rollback
                .record_snapshot(
                    input.server_id.clone(),
                    canonical.clone(),
                    bytes,
                    previous_mode(session, &canonical).await,
                    self.backend.now(),
                )?
                .map(|entry| entry.id),
            _ => None,
        };
        let path = PathBuf::from(&canonical);
        session
            .write_bytes(path.clone(), input.content.clone().into_bytes())
            .await?;
        if let Some(mode) = input.mode {
            session.chmod(path, mode).await?;
        }
        Ok(ToolOutcome::Executed(FileWriteOutput {
            path: canonical,
            backup_id,
            unified_diff: diff,
            bytes_written: input.content.len() as u64,
        }))
    }

    // 8. fs_patch -----------------------------------------------------------

    pub async fn fs_patch(
        &self,
        input: FsPatchInput,
        mode: ApprovalMode,
    ) -> Result<ToolOutcome<FileWriteOutput>, ExecutorError> {
        let session = self.session(&input.server_id)?;
        let canonical = self.canonical_remote(session, &input.path, true).await?;
        let dirty = self.dirty_for(&input.server_id, std::slice::from_ref(&canonical));
        let ctx = self.context(&input.server_id, dirty);
        // The policy runs BEFORE reading a single byte: a denied file must
        // always answer `Denied`, without leaking hints about its contents
        // through `PatchError::NotFound` or `BinaryFile`.
        let action = McpAction::FsPatch {
            server_id: input.server_id.clone(),
            path: input.path.clone(),
            canonical_path: Some(canonical.clone()),
            size: None,
        };
        let mut preview = Self::preview(
            "fs_patch",
            &input.server_id,
            std::slice::from_ref(&canonical),
        );
        let first = self.policy().evaluate_with_preview(&action, &ctx, &preview);
        if first.outcome == Decision::Deny {
            return Ok(ToolOutcome::Denied(first));
        }
        // Patching has its own limit instead of `rollback.max_file_bytes`: a
        // file over the backup limit must still be patchable, with a
        // `FileExceedsRollbackLimit` warning.
        let limit = MAX_PATCH_BYTES.max(self.rollback.config().max_file_bytes);
        let (original_bytes, truncated) = session
            .read_bytes_limited(PathBuf::from(&canonical), limit)
            .await?;
        if truncated {
            return Err(ExecutorError::FileTooLarge(canonical.clone()));
        }
        let original = Self::text(&original_bytes, &input.path)?;
        let result = patch::apply_edits(&original, &input.edits)?;
        // Evaluate again with the real size to attach the rollback warning.
        let action = McpAction::FsPatch {
            server_id: input.server_id.clone(),
            path: input.path.clone(),
            canonical_path: Some(canonical.clone()),
            size: Some(result.updated.len() as u64),
        };
        let dirty = self.dirty_for(&input.server_id, std::slice::from_ref(&canonical));
        let ctx = self.context(&input.server_id, dirty);
        preview.agent_reason = input.reason.clone();
        preview.unified_diff = Some(result.unified_diff.clone());
        if let Some(outcome) = self.gate(&action, &ctx, mode, preview)? {
            return Ok(outcome);
        }
        let backup_id = self
            .rollback
            .record_snapshot(
                input.server_id.clone(),
                canonical.clone(),
                original_bytes,
                previous_mode(session, &canonical).await,
                self.backend.now(),
            )?
            .map(|entry| entry.id);
        session
            .write_bytes(
                PathBuf::from(&canonical),
                result.updated.clone().into_bytes(),
            )
            .await?;
        Ok(ToolOutcome::Executed(FileWriteOutput {
            path: canonical,
            backup_id,
            unified_diff: result.unified_diff,
            bytes_written: result.updated.len() as u64,
        }))
    }

    // 9. fs_mkdir -----------------------------------------------------------

    pub async fn fs_mkdir(
        &self,
        input: FsMkdirInput,
        mode: ApprovalMode,
    ) -> Result<ToolOutcome<PathOutput>, ExecutorError> {
        let session = self.session(&input.server_id)?;
        let canonical = self.canonical_remote(session, &input.path, false).await?;
        let dirty = self.dirty_for(&input.server_id, std::slice::from_ref(&canonical));
        let action = McpAction::FsMkdir {
            server_id: input.server_id.clone(),
            path: input.path.clone(),
            canonical_path: Some(canonical.clone()),
        };
        let ctx = self.context(&input.server_id, dirty);
        let mut preview = Self::preview(
            "fs_mkdir",
            &input.server_id,
            std::slice::from_ref(&canonical),
        );
        preview.agent_reason = input.reason.clone();
        if let Some(outcome) = self.gate(&action, &ctx, mode, preview)? {
            return Ok(outcome);
        }
        session.mkdir(PathBuf::from(&canonical)).await?;
        Ok(ToolOutcome::Executed(PathOutput { path: canonical }))
    }

    // 10. fs_move -----------------------------------------------------------

    pub async fn fs_move(
        &self,
        input: FsMoveInput,
        mode: ApprovalMode,
    ) -> Result<ToolOutcome<MoveOutput>, ExecutorError> {
        let session = self.session(&input.server_id)?;
        let from = self.canonical_remote(session, &input.from, true).await?;
        let to = Self::move_destination(session, &input.to).await?;
        let dirty = self.dirty_for(&input.server_id, &[from.clone(), to.clone()]);
        let action = McpAction::FsMove {
            server_id: input.server_id.clone(),
            from: input.from.clone(),
            from_canonical_path: Some(from.clone()),
            to: input.to.clone(),
            to_canonical_path: Some(to.clone()),
        };
        let ctx = self.context(&input.server_id, dirty);
        let mut preview = Self::preview("fs_move", &input.server_id, &[from.clone(), to.clone()]);
        preview.agent_reason = input.reason.clone();
        if let Some(outcome) = self.gate(&action, &ctx, mode, preview)? {
            return Ok(outcome);
        }
        session
            .rename_exclusive(PathBuf::from(&from), PathBuf::from(&to))
            .await?;
        Ok(ToolOutcome::Executed(MoveOutput { from, to }))
    }

    // 11. fs_delete ---------------------------------------------------------

    pub async fn fs_delete(
        &self,
        input: FsDeleteInput,
        mode: ApprovalMode,
    ) -> Result<ToolOutcome<DeleteOutput>, ExecutorError> {
        let session = self.session(&input.server_id)?;
        let canonical = self.canonical_remote(session, &input.path, true).await?;
        let dirty = self.dirty_for(&input.server_id, std::slice::from_ref(&canonical));
        let action = McpAction::FsDelete {
            server_id: input.server_id.clone(),
            path: input.path.clone(),
            canonical_path: Some(canonical.clone()),
        };
        let ctx = self.context(&input.server_id, dirty);
        let mut preview = Self::preview(
            "fs_delete",
            &input.server_id,
            std::slice::from_ref(&canonical),
        );
        preview.agent_reason = input.reason.clone();
        let path = PathBuf::from(&canonical);
        let entry = if input.recursive {
            preview.scope_parameter = Some(RECURSIVE.into());
            None
        } else {
            let entry = session.stat(path.clone()).await?;
            if entry.kind == vela_core::EntryKind::Directory {
                preview.scope_parameter = Some("Empty directory only".into());
            }
            Some(entry)
        };
        if let Some(outcome) = self.gate(&action, &ctx, mode, preview)? {
            return Ok(outcome);
        }
        let mut backup_id = None;
        match entry {
            None => session.remove_tree(path).await?,
            Some(entry) if entry.kind == vela_core::EntryKind::Directory => {
                session.remove_dir(path).await?;
            }
            Some(entry) => {
                if entry.kind == vela_core::EntryKind::File {
                    let limit = self.rollback.config().max_file_bytes;
                    let (bytes, truncated) =
                        session.read_bytes_limited(path.clone(), limit).await?;
                    if !truncated {
                        backup_id = self
                            .rollback
                            .record_snapshot(
                                input.server_id.clone(),
                                canonical.clone(),
                                bytes,
                                entry.mode,
                                self.backend.now(),
                            )?
                            .map(|backup| backup.id);
                    }
                }
                session.remove_file(path).await?;
            }
        }
        Ok(ToolOutcome::Executed(DeleteOutput {
            path: canonical,
            backup_id,
            recursive: input.recursive,
        }))
    }

    // 12. fs_chmod ----------------------------------------------------------

    pub async fn fs_chmod(
        &self,
        input: FsChmodInput,
        mode: ApprovalMode,
    ) -> Result<ToolOutcome<ChmodOutput>, ExecutorError> {
        let session = self.session(&input.server_id)?;
        let canonical = self.canonical_remote(session, &input.path, true).await?;
        let dirty = self.dirty_for(&input.server_id, std::slice::from_ref(&canonical));
        let action = McpAction::FsChmod {
            server_id: input.server_id.clone(),
            path: input.path.clone(),
            canonical_path: Some(canonical.clone()),
        };
        let ctx = self.context(&input.server_id, dirty);
        let mut preview = Self::preview(
            "fs_chmod",
            &input.server_id,
            std::slice::from_ref(&canonical),
        );
        preview.agent_reason = input.reason.clone();
        if let Some(outcome) = self.gate(&action, &ctx, mode, preview)? {
            return Ok(outcome);
        }
        session.chmod(PathBuf::from(&canonical), input.mode).await?;
        Ok(ToolOutcome::Executed(ChmodOutput {
            path: canonical,
            mode: input.mode & 0o7777,
        }))
    }

    // 13. transfer_upload ---------------------------------------------------

    pub async fn transfer_upload(
        &self,
        input: TransferUploadInput,
        mode: ApprovalMode,
    ) -> Result<ToolOutcome<TransferOutput>, ExecutorError> {
        let session = self.session(&input.server_id)?;
        let (local_canonical, local) = self.canonical_local(&input.local_path, true)?;
        let remote = self
            .canonical_remote(session, &input.remote_path, false)
            .await?;
        let size = std::fs::metadata(&local)?.len();
        let dirty = self.dirty_for(&input.server_id, std::slice::from_ref(&remote));
        let action = McpAction::TransferUpload {
            server_id: input.server_id.clone(),
            local_path: input.local_path.clone(),
            local_canonical_path: Some(local_canonical.clone()),
            remote_path: input.remote_path.clone(),
            remote_canonical_path: Some(remote.clone()),
            size: Some(size),
        };
        let ctx = self.transfer_context(&input.server_id, dirty, &local_canonical);
        let mut preview = Self::preview(
            "transfer_upload",
            &input.server_id,
            &[local_canonical.clone(), remote.clone()],
        );
        preview.agent_reason = input.reason.clone();
        if let Some(outcome) = self.gate(&action, &ctx, mode, preview)? {
            return Ok(outcome);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        session
            .upload(local, PathBuf::from(&remote), |_| {}, cancel)
            .await?;
        Ok(ToolOutcome::Executed(TransferOutput {
            local_path: local_canonical,
            remote_path: remote,
            bytes: size,
        }))
    }

    // 14. transfer_download -------------------------------------------------

    pub async fn transfer_download(
        &self,
        input: TransferDownloadInput,
        mode: ApprovalMode,
    ) -> Result<ToolOutcome<TransferOutput>, ExecutorError> {
        let session = self.session(&input.server_id)?;
        let remote = self
            .canonical_remote(session, &input.remote_path, true)
            .await?;
        let (local_canonical, local) = self.canonical_local(&input.local_path, false)?;
        let dirty = self.dirty_for(&input.server_id, std::slice::from_ref(&remote));
        let action = McpAction::TransferDownload {
            server_id: input.server_id.clone(),
            local_path: input.local_path.clone(),
            local_canonical_path: Some(local_canonical.clone()),
            remote_path: input.remote_path.clone(),
            remote_canonical_path: Some(remote.clone()),
            size: None,
        };
        let ctx = self.transfer_context(&input.server_id, dirty, &local_canonical);
        let mut preview = Self::preview(
            "transfer_download",
            &input.server_id,
            &[remote.clone(), local_canonical.clone()],
        );
        preview.agent_reason = input.reason.clone();
        if let Some(outcome) = self.gate(&action, &ctx, mode, preview)? {
            return Ok(outcome);
        }
        if let Some(parent) = local.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        session
            .download(PathBuf::from(&remote), local, |_| {}, cancel)
            .await?;
        let bytes = std::fs::metadata(&local_canonical)?.len();
        Ok(ToolOutcome::Executed(TransferOutput {
            local_path: local_canonical,
            remote_path: remote,
            bytes,
        }))
    }

    // 15. exec_command ------------------------------------------------------

    pub async fn exec_command(
        &self,
        input: ExecCommandInput,
        mode: ApprovalMode,
    ) -> Result<ToolOutcome<ExecOutput>, ExecutorError> {
        let session = self.session(&input.server_id)?;
        let ctx = self.context(&input.server_id, false);
        let action = McpAction::ExecCommand {
            server_id: input.server_id.clone(),
            command: input.command.clone(),
        };
        let mut decision = self
            .policy()
            .evaluate_exec_base(&action, &ctx, input.cwd.as_deref());
        // A denied command can never be downgraded to `Ask` by a cwd outside
        // the scope, not even with a prior approval.
        if decision.outcome == Decision::Deny {
            return Ok(ToolOutcome::Denied(decision));
        }
        let mut preview = Self::preview("exec_command", &input.server_id, &[]);
        preview.agent_reason = input.reason.clone();
        let canonical_cwd = match &input.cwd {
            Some(cwd) => Some(self.canonical_remote(session, cwd, true).await?),
            None => None,
        };
        preview.command = Some(match &canonical_cwd {
            Some(cwd) => vela_core::exec_remote_command(&input.command, Some(cwd)),
            None => input.command.clone(),
        });
        let is_check = decision.matched_rule.starts_with("check_")
            || (matches!(
                decision.matched_rule.as_str(),
                "sudo_requires_approval" | "on_demand_ask" | "jit_scoped_allow"
            ) && crate::checks::is_check_syntax(&input.command));
        let home = if canonical_cwd.is_none() && is_check {
            Some(vela_core::path::remote_text(&session.home_dir().await?).into_owned())
        } else {
            None
        };
        let policy = self.policy();
        decision =
            policy.evaluate_exec_base(&action, &ctx, canonical_cwd.as_deref().or(home.as_deref()));
        if decision.outcome == Decision::Deny {
            return Ok(ToolOutcome::Denied(decision));
        }
        if let (Some(cwd), Some(canonical)) = (&input.cwd, &canonical_cwd) {
            // The working directory is validated like any other remote path.
            let path_action = McpAction::FsList {
                server_id: input.server_id.clone(),
                path: cwd.clone(),
                canonical_path: Some(canonical.clone()),
            };
            preview.paths.push(canonical.clone());
            let path_decision = if is_check {
                let (_, denied) = policy.effective_remote_path_scopes(&input.server_id);
                if let path::PathAccess::Denied { .. } =
                    path::check_remote_path(cwd, Some(canonical), &[], &denied)
                {
                    return Ok(ToolOutcome::Denied(PolicyDecision {
                        outcome: Decision::Deny,
                        matched_rule: "check_denied_path".into(),
                        reason: "The check targets a blocked remote working directory.".into(),
                        warnings: decision.warnings,
                        requires_launch_vela: false,
                    }));
                }
                None
            } else {
                Some(policy.evaluate_working_directory(&path_action, &ctx, &preview))
            };
            if let Some(path_decision) = path_decision {
                if path_decision.outcome == Decision::Deny {
                    return Ok(ToolOutcome::Denied(path_decision));
                }
                // Only an `Allow` can be raised to `Ask`: an earlier `Ask`
                // keeps its rule and reason; `Deny` has already returned above.
                if path_decision.outcome == Decision::Ask && decision.outcome == Decision::Allow {
                    let mut warnings = decision.warnings.clone();
                    warnings.extend(path_decision.warnings.clone());
                    decision = PolicyDecision {
                        outcome: Decision::Ask,
                        matched_rule: path_decision.matched_rule.clone(),
                        reason: format!("Working directory: {}", path_decision.reason),
                        warnings,
                        requires_launch_vela: false,
                    };
                } else {
                    decision.warnings.extend(path_decision.warnings);
                }
            }
        }
        let decision = policy.finish_evaluation(decision, &ctx, Some(&preview));
        if let Some(outcome) = self.gate_decision(decision, mode, preview)? {
            return Ok(outcome);
        }
        let options = ExecOptions {
            // Runs in the validated canonical path, not in the raw string.
            cwd: canonical_cwd,
            timeout: Duration::from_secs(input.timeout_secs.unwrap_or(30).clamp(1, 300)),
            max_output_bytes: 64 * 1024,
        };
        let output = session.exec(input.command.clone(), options).await?;
        Ok(ToolOutcome::Executed(output))
    }
}

async fn collect_entries(
    session: &Session,
    root: &Path,
    directory: &Path,
    depth: u8,
    output: &mut Vec<FsEntry>,
    allowed: &[String],
    denied: &[String],
) -> Result<(), ExecutorError> {
    let mut listed = session.list_dir(directory.to_path_buf()).await?;
    listed.sort_by(|a, b| a.name.cmp(&b.name));
    for entry in listed {
        // The core Windows path adapter treats backslashes as separators.
        // Such names cannot be addressed faithfully and must never bypass scopes.
        if cfg!(windows) && entry.name.to_string_lossy().contains('\\') {
            continue;
        }
        let full = PathBuf::from(join_remote(
            &directory.to_string_lossy(),
            &entry.name.to_string_lossy(),
        ));
        // Paths on the critical, profile or server denylist (such as `.ssh` or
        // `.env`) are neither listed nor walked.
        let access = path::check_remote_path(&full.to_string_lossy(), None, allowed, denied);
        if matches!(access, PathAccess::Denied { .. }) {
            continue;
        }
        let can_descend = matches!(access, PathAccess::Allowed { .. });
        let relative = full.to_string_lossy();
        let root_prefix = format!("{}/", root.to_string_lossy().trim_end_matches('/'));
        let relative = relative
            .strip_prefix(&root_prefix)
            .unwrap_or(&relative)
            .to_owned();
        output.push(FsEntry {
            path: relative,
            name: entry.name.to_string_lossy().into_owned(),
            kind: entry_kind(&entry),
            size: entry.size,
            mode: entry.mode,
            mtime_secs: entry.mtime.and_then(system_secs),
        });
        // Only real folders are descended into: `entry.is_directory()` is true
        // for symlinks to folders and could leave the scope or enter a loop.
        if depth > 1 && can_descend && entry.kind == vela_core::EntryKind::Directory {
            Box::pin(collect_entries(
                session,
                root,
                &full,
                depth - 1,
                output,
                allowed,
                denied,
            ))
            .await?;
        }
    }
    Ok(())
}

async fn previous_mode(session: &Session, path: &str) -> Option<u32> {
    session
        .stat(PathBuf::from(path))
        .await
        .ok()
        .and_then(|entry| entry.mode)
}

fn destination_parent(error: vela_core::Error) -> ExecutorError {
    if error.io_kind() == Some(io::ErrorKind::NotFound) {
        ExecutorError::DestinationParentMissing
    } else {
        error.into()
    }
}

/// Merges two rule lists, keeping the order and dropping duplicates.
fn merge_unique(base: Vec<String>, extra: &[String]) -> Vec<String> {
    let mut merged = base;
    for value in extra {
        if !merged.contains(value) {
            merged.push(value.clone());
        }
    }
    merged
}

fn system_secs(time: SystemTime) -> Option<u64> {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_secs())
}

fn entry_kind(entry: &vela_core::Entry) -> String {
    format!("{:?}", entry.kind).to_lowercase()
}

// Inputs --------------------------------------------------------------------

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct ListServersInput {}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct DescribePermissionsInput {
    pub server_id: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct GetUiContextInput {
    /// When given, it must match the server active in the interface.
    #[serde(default)]
    pub server_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FsListInput {
    pub server_id: String,
    pub path: String,
    #[serde(default)]
    pub depth: Option<u8>,
    #[serde(default)]
    pub pattern: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FsStatInput {
    pub server_id: String,
    pub path: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FsReadInput {
    pub server_id: String,
    pub path: String,
    #[serde(default)]
    pub start_line: Option<usize>,
    #[serde(default)]
    pub max_lines: Option<usize>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FsWriteInput {
    pub server_id: String,
    pub path: String,
    pub content: String,
    #[serde(default)]
    pub mode: Option<u32>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FsPatchInput {
    pub server_id: String,
    pub path: String,
    pub edits: Vec<TextEdit>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FsMkdirInput {
    pub server_id: String,
    pub path: String,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FsMoveInput {
    pub server_id: String,
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FsDeleteInput {
    pub server_id: String,
    pub path: String,
    #[serde(default)]
    pub recursive: bool,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FsChmodInput {
    pub server_id: String,
    pub path: String,
    pub mode: u32,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TransferUploadInput {
    pub server_id: String,
    pub local_path: String,
    pub remote_path: String,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TransferDownloadInput {
    pub server_id: String,
    pub remote_path: String,
    pub local_path: String,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ExecCommandInput {
    pub server_id: String,
    pub command: String,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    #[serde(default)]
    pub reason: Option<String>,
}

// Outputs -------------------------------------------------------------------

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct AgentServerSummary {
    pub id: String,
    pub alias: Option<String>,
    pub notes: Option<String>,
    pub availability: String,
    pub connected: bool,
    pub effective_profile: String,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub user: Option<String>,
}

impl From<crate::AgentServerInfo> for AgentServerSummary {
    fn from(info: crate::AgentServerInfo) -> Self {
        Self {
            id: info.id,
            alias: info.alias,
            notes: info.notes,
            availability: format!("{:?}", info.availability).to_lowercase(),
            connected: info.connected,
            effective_profile: info.effective_profile,
            host: info.host,
            port: info.port,
            user: info.user,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PermissionsInfo {
    pub server_id: String,
    pub alias: Option<String>,
    pub notes: Option<String>,
    pub availability: String,
    pub connected: bool,
    pub profile_id: String,
    #[serde(default)]
    pub level_name: String,
    #[serde(default)]
    pub categories: BTreeMap<String, String>,
    #[serde(default)]
    pub check_commands: Vec<String>,
    pub operations: BTreeMap<String, Decision>,
    pub allowed_remote_paths: Vec<String>,
    pub denied_remote_paths: Vec<String>,
    pub allowed_local_paths: Vec<String>,
    pub allowed_commands: Vec<String>,
    pub denied_commands: Vec<String>,
    pub exec_mode: String,
    pub sudo: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct UiContext {
    pub server_id: String,
    pub current_remote_path: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FsEntry {
    pub path: String,
    pub name: String,
    pub kind: String,
    pub size: Option<u64>,
    pub mode: Option<u32>,
    pub mtime_secs: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FsListOutput {
    pub entries: Vec<FsEntry>,
    pub depth: u8,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FsStatOutput {
    pub path: String,
    pub kind: String,
    pub is_directory: bool,
    pub size: Option<u64>,
    pub mode: Option<u32>,
    pub mtime_secs: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FsReadOutput {
    pub content: String,
    pub total_lines: usize,
    pub start_line: usize,
    pub returned_lines: usize,
    pub truncated: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FileWriteOutput {
    pub path: String,
    pub backup_id: Option<String>,
    pub unified_diff: String,
    pub bytes_written: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PathOutput {
    pub path: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct MoveOutput {
    pub from: String,
    pub to: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct DeleteOutput {
    pub path: String,
    pub backup_id: Option<String>,
    pub recursive: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ChmodOutput {
    pub path: String,
    pub mode: u32,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TransferOutput {
    pub local_path: String,
    pub remote_path: String,
    pub bytes: u64,
}

fn normalize_remote_input(value: &str) -> Result<String, path::PathError> {
    if cfg!(windows) && value.contains('\\') {
        return Err(path::PathError::NotAbsolute(value.to_owned()));
    }
    normalize_lexical(value)
}

fn join_remote(parent: &str, name: &str) -> String {
    format!("{}/{}", parent.trim_end_matches('/'), name)
}

fn local_display(path: &Path) -> String {
    let value = path.to_string_lossy();
    if cfg!(windows) {
        crate::path::clean_windows_path(&value)
    } else {
        value.into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone)]
    struct TestBackend {
        ui: Option<(String, String)>,
        gui_open: bool,
        dirty: bool,
    }

    impl McpBackend for TestBackend {
        fn list_servers(&self) -> Vec<(String, ServerIdentity)> {
            Vec::new()
        }
        fn session(&self, _: &str) -> Option<&Session> {
            None
        }
        fn edits_dirty(&self, _: &str, _: &str) -> bool {
            self.dirty
        }
        fn ui_context(&self) -> Option<(String, String)> {
            self.ui.clone()
        }
        fn vela_gui_open(&self) -> bool {
            self.gui_open
        }
        fn vela_config_dir(&self) -> Option<PathBuf> {
            None
        }
    }

    fn plain_backend() -> TestBackend {
        TestBackend {
            ui: None,
            gui_open: true,
            dirty: false,
        }
    }

    fn executor_with(
        backend: TestBackend,
        config: McpConfig,
    ) -> (tempfile::TempDir, Executor<TestBackend>) {
        let dir = tempfile::tempdir().unwrap();
        let rollback =
            Arc::new(RollbackStore::new(dir.path().join("rollback"), Default::default()).unwrap());
        (dir, Executor::new(backend, config, rollback))
    }

    #[test]
    fn remote_joins_keep_posix_scope_boundaries() {
        assert_eq!(join_remote("/", "file"), "/file");
        let full = join_remote("/srv/api", "nested/.ssh/id_rsa");
        assert_eq!(full, "/srv/api/nested/.ssh/id_rsa");
        assert!(matches!(
            path::check_remote_path(&full, None, &["/srv/**".into()], &["**/.ssh/**".into()]),
            PathAccess::Denied { .. }
        ));
        #[cfg(windows)]
        assert!(normalize_remote_input(r"/srv/api\..\.ssh").is_err());
    }

    #[test]
    fn inputs_and_outputs_round_trip_as_json() {
        let input = FsPatchInput {
            server_id: "srv".into(),
            path: "/srv/api/app.js".into(),
            edits: vec![TextEdit {
                old_text: "a".into(),
                new_text: "b".into(),
            }],
            reason: None,
        };
        let json = serde_json::to_string(&input).unwrap();
        assert_eq!(serde_json::from_str::<FsPatchInput>(&json).unwrap(), input);
        let outcome: ToolOutcome<PathOutput> =
            serde_json::from_str(r#"{"status":"executed","path":"/tmp/x"}"#).unwrap();
        assert_eq!(
            outcome.executed(),
            Some(PathOutput {
                path: "/tmp/x".into()
            })
        );
    }

    #[test]
    fn approved_once_still_denies_edits_conflict() {
        let mut config = McpConfig {
            enabled: true,
            ..McpConfig::default()
        };
        config.servers.insert(
            "srv".into(),
            crate::ServerMcpPolicy {
                availability: crate::ServerAvailability::Headless,
                profile_id: "development".into(),
                ..Default::default()
            },
        );
        let (_dir, executor) = executor_with(plain_backend(), config);
        let mut ctx = executor.context("srv", true);
        ctx.server_connected = true;
        let action = McpAction::FsWrite {
            server_id: "srv".into(),
            path: "/srv/api/a".into(),
            canonical_path: Some("/srv/api/a".into()),
            size: Some(4),
        };
        let decision = executor.policy.evaluate(&action, &ctx);
        let outcome: ToolOutcome<PathOutput> = executor
            .gate_decision(
                decision,
                ApprovalMode::ApprovedOnce,
                ApprovalPreview::default(),
            )
            .unwrap()
            .unwrap();
        assert!(outcome.is_denied());
    }

    #[test]
    fn get_ui_context_only_exposes_the_active_server_and_its_policy() {
        let mut config = McpConfig {
            enabled: true,
            share_ui_context: true,
            ..McpConfig::default()
        };
        config.servers.insert(
            "activo".into(),
            crate::ServerMcpPolicy {
                availability: crate::ServerAvailability::Disabled,
                profile_id: "readonly".into(),
                ..Default::default()
            },
        );
        config.servers.insert(
            "other".into(),
            crate::ServerMcpPolicy {
                availability: crate::ServerAvailability::Headless,
                profile_id: "readonly".into(),
                ..Default::default()
            },
        );
        let backend = TestBackend {
            ui: Some(("activo".into(), "/srv/activo".into())),
            ..plain_backend()
        };
        let (_dir, executor) = executor_with(backend, config);

        // Asking for another server doesn't reveal the active one's path.
        let outcome = executor
            .get_ui_context(
                GetUiContextInput {
                    server_id: Some("other".into()),
                },
                ApprovalMode::Normal,
            )
            .unwrap();
        assert!(outcome.is_denied());
        assert!(outcome.executed().is_none());

        // Without an identifier, the server that is really active is evaluated:
        // Disabled.
        let outcome = executor
            .get_ui_context(GetUiContextInput { server_id: None }, ApprovalMode::Normal)
            .unwrap();
        assert!(outcome.is_denied());
    }

    #[test]
    fn vela_gui_open_false_fails_closed_on_ask() {
        let mut config = McpConfig {
            enabled: true,
            ..McpConfig::default()
        };
        config.servers.insert(
            "srv".into(),
            crate::ServerMcpPolicy {
                availability: crate::ServerAvailability::Headless,
                profile_id: "development".into(),
                allowed_remote_paths: vec!["/srv/api/**".into()],
                ..Default::default()
            },
        );
        let backend = TestBackend {
            gui_open: false,
            ..plain_backend()
        };
        let (_dir, executor) = executor_with(backend, config);
        let ctx = executor.context("srv", false);
        assert!(!ctx.vela_gui_open);
        let action = McpAction::FsDelete {
            server_id: "srv".into(),
            path: "/srv/api/app.js".into(),
            canonical_path: Some("/srv/api/app.js".into()),
        };
        let decision = executor.policy.evaluate(&action, &ctx);
        assert_eq!(decision.outcome, Decision::Deny);
        assert_eq!(decision.matched_rule, "headless_fail_closed");
    }

    #[test]
    fn approval_preview_keeps_the_agent_reason() {
        let decision = PolicyDecision {
            outcome: Decision::Ask,
            matched_rule: "rule".into(),
            reason: "policy reason".into(),
            warnings: Vec::new(),
            requires_launch_vela: false,
        };
        let preview = ApprovalPreview {
            agent_reason: Some("agent reason".into()),
            ..ApprovalPreview::default()
        };
        let (_dir, executor) = executor_with(plain_backend(), McpConfig::default());
        let outcome: ToolOutcome<PathOutput> = executor
            .gate_decision(decision, ApprovalMode::Normal, preview)
            .unwrap()
            .unwrap();
        match outcome {
            ToolOutcome::NeedsApproval { preview, .. } => {
                assert_eq!(preview.agent_reason.as_deref(), Some("agent reason"));
                assert_eq!(preview.reason, "policy reason");
            }
            other => panic!("se esperaba NeedsApproval: {other:?}"),
        }
    }
}
