//! The core of Vela's MCP system.
//!
//! This crate doesn't depend on the interface: it holds the `mcp.toml` schema,
//! the permission profiles, the scopes of local and remote paths, the
//! structured command validator, the temporary permissions per operation, the
//! [`PolicyEngine`] that decides and explains itself, the backup storage, the
//! text patcher and the executor of the 15 v1 tools over `vela_core::Session`.
//! The stdio transport can use SSH sessions of its own or forward calls to Vela
//! over local IPC.
//!
//! The policy engine is pure. The executor does I/O only after the policy
//! allows the action or the person has approved an `Ask` call, and in that
//! second case it evaluates the policy again.
//!
//! Local IPC is authenticated: Unix sockets or Windows named pipes of the same
//! user.

pub mod checks;
pub mod cli;
pub mod command;
pub mod config;
pub mod executor;
pub mod harness;
pub mod headless;
pub mod ipc;
pub mod jit;
mod ndjson;
pub mod patch;
pub mod path;
pub mod policy;
pub mod presets;
pub mod protocol;
pub mod rollback;
pub mod tools;

pub use command::{CommandCheck, CommandError, CommandWarning, OperatorKind, Token};
pub use config::{
    Decision, ExecMode, HeadlessAskBehavior, McpConfig, RollbackConfig, ServerAvailability,
    ServerMcpPolicy, to_json,
};
pub use executor::{
    ApprovalMode, ApprovalPreview, ChmodOutput, DeleteOutput, DescribePermissionsInput,
    ExecCommandInput, Executor, ExecutorError, FileWriteOutput, FsChmodInput, FsDeleteInput,
    FsEntry, FsListInput, FsListOutput, FsMkdirInput, FsMoveInput, FsPatchInput, FsReadInput,
    FsReadOutput, FsStatInput, FsStatOutput, FsWriteInput, GetUiContextInput, ListServersInput,
    McpBackend, MoveOutput, PathOutput, PermissionsInfo, ToolOutcome, TransferDownloadInput,
    TransferOutput, TransferUploadInput, UiContext,
};
pub use jit::{JitGrants, ScopedGrant};
pub use patch::{PatchError, PatchResult, TextEdit, apply_edits, unified_diff};
pub use path::{PathAccess, PathError};
pub use policy::{
    AgentServerInfo, EvalContext, McpAction, PolicyDecision, PolicyEngine, PolicyWarning,
    ServerIdentity,
};
pub use presets::{PermissionProfile, critical_denied_paths};
pub use rollback::{
    BackupEntry, ROLLBACK_DIR_NAME, RollbackStore, RollbackUsage, restore_snapshot,
};
