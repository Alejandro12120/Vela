//! The v1 tool catalogue and the typed dispatch to the executor.

use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::{executor::*, protocol::RpcError};

fn schema(required: &[(&str, Value)], optional: &[(&str, Value)]) -> Value {
    let properties: Map<_, _> = required
        .iter()
        .chain(optional)
        .map(|(name, value)| ((*name).to_owned(), value.clone()))
        .collect();
    json!({
        "type": "object", "properties": properties, "additionalProperties": false,
        "required": required.iter().map(|(name, _)| name).collect::<Vec<_>>(),
    })
}

fn string(description: &str) -> Value {
    json!({"type": "string", "description": description})
}

fn optional(mut property: Value) -> Value {
    property["type"] = json!([property["type"], "null"]);
    property
}

fn integer(description: &str, max: u64) -> Value {
    json!({"type": "integer", "description": description, "minimum": 0, "maximum": max})
}

fn dispatch_result<T: Serialize>(
    outcome: Result<ToolOutcome<T>, ExecutorError>,
) -> Result<ToolOutcome<Value>, ExecutorError> {
    Ok(match outcome? {
        ToolOutcome::Executed(value) => {
            ToolOutcome::Executed(serde_json::to_value(value).map_err(std::io::Error::other)?)
        }
        ToolOutcome::Denied(decision) => ToolOutcome::Denied(decision),
        ToolOutcome::NeedsApproval { decision, preview } => {
            ToolOutcome::NeedsApproval { decision, preview }
        }
    })
}

macro_rules! invoke {
    ($result:expr, sync) => {
        dispatch_result($result)
    };
    ($result:expr, async) => {
        dispatch_result($result.await)
    };
}

macro_rules! tools {
    ($(
        $variant:ident($input:ty) => $name:ident $kind:ident, $description:literal,
        { $($required:ident: $req:expr),* }, { $($optional:ident: $opt:expr),* };
    )*) => {
        /// A v1 call with arguments the transport has validated.
        #[derive(Clone, Debug)]
        pub enum ToolCall {
            $($variant($input),)*
        }

        impl ToolCall {
            pub fn parse(name: &str, arguments: Value) -> Result<Self, RpcError> {
                let fields = arguments.as_object().ok_or_else(RpcError::invalid_params)?;
                if name == "fs_patch"
                    && let Some(edits) = fields.get("edits").and_then(Value::as_array)
                    && edits.iter().filter_map(Value::as_object).any(|edit| {
                        edit.keys().any(|key| key != "old_text" && key != "new_text")
                    })
                {
                    return Err(RpcError::invalid_params());
                }
                match name {
                    $(stringify!($name) => {
                        let keys: &[&str] = &[$(stringify!($required),)* $(stringify!($optional),)*];
                        if fields.keys().any(|key| !keys.contains(&key.as_str())) {
                            return Err(RpcError::invalid_params());
                        }
                        serde_json::from_value(arguments)
                            .map(Self::$variant)
                            .map_err(|_| RpcError::invalid_params())
                    })*
                    _ => Err(RpcError::new(-32602, "Unknown tool.")),
                }
            }

            pub fn name(&self) -> &'static str {
                match self { $(Self::$variant(_) => stringify!($name),)* }
            }

            pub fn arguments(&self) -> Value {
                match self { $(Self::$variant(input) => json!(input),)* }
            }

            pub async fn execute<B: McpBackend>(
                self, executor: &Executor<B>, mode: ApprovalMode,
            ) -> Result<ToolOutcome<Value>, ExecutorError> {
                match self {
                    $(Self::$variant(input) => invoke!(executor.$name(input, mode), $kind),)*
                }
            }
        }

        /// The MCP definitions for `tools/list`.
        pub fn definitions() -> Vec<Value> {
            vec![$(json!({
                "name": stringify!($name), "description": $description,
                "inputSchema": schema(
                    &[$((stringify!($required), $req)),*],
                    &[$((stringify!($optional), $opt)),*],
                ),
            })),*]
        }
    };
}

tools! {
    ListServers(ListServersInput) => list_servers sync, "Lists the servers available to the agent.",
    {}, {};
    DescribePermissions(DescribePermissionsInput) => describe_permissions sync, "Show the server’s permission level, category decisions, supported checks, shared folders and detailed rules.",
    { server_id: server_id() }, {};
    GetUiContext(GetUiContextInput) => get_ui_context sync, "Returns the active server and path when Vela shares that context.",
    {}, { server_id: optional(string("ID of the server expected to be active.")) };
    FsList(FsListInput) => fs_list async, "Lists a remote folder within the allowed scope.",
    { server_id: server_id(), path: remote_path() },
    { depth: optional(integer("Depth (1 by default, effective maximum 5).", u8::MAX.into())), pattern: optional(string("Glob to filter entries.")) };
    FsStat(FsStatInput) => fs_stat async, "Reads the metadata of a remote file or folder.",
    { server_id: server_id(), path: remote_path() }, {};
    FsRead(FsReadInput) => fs_read async, "Reads a page of a remote text file (up to 512 KiB).",
    { server_id: server_id(), path: remote_path() },
    { start_line: optional(integer("First line to return (0-based: the first line is 0).", usize::MAX as u64)), max_lines: optional(integer("Lines to return (500 by default, effective maximum 5000).", usize::MAX as u64)) };
    FsWrite(FsWriteInput) => fs_write async, "Creates a remote text file or replaces its contents.",
    { server_id: server_id(), path: remote_path(), content: string("The complete UTF-8 contents.") },
    { mode: optional(file_mode()), reason: approval_reason() };
    FsPatch(FsPatchInput) => fs_patch async, "Applies precise replacements to a remote text file.",
    { server_id: server_id(), path: remote_path(), edits: edit_schema() },
    { reason: approval_reason() };
    FsMkdir(FsMkdirInput) => fs_mkdir async, "Creates a remote folder.",
    { server_id: server_id(), path: remote_path() }, { reason: approval_reason() };
    FsMove(FsMoveInput) => fs_move async, "Moves or renames a remote file or folder. The destination must be free and its parent folder must exist.",
    { server_id: server_id(), from: string("Absolute remote path of the source."), to: string("Absolute remote path with the final name. To move into an existing folder, include the name of the source file or folder.") }, { reason: approval_reason() };
    FsDelete(FsDeleteInput) => fs_delete async, "Deletes a file or an empty folder by default. Use recursive: true to delete a folder with contents.",
    { server_id: server_id(), path: remote_path() },
    { recursive: json!({"type": "boolean", "default": false, "description": "With false, only a file or an empty folder can be deleted. With true, the whole tree is deleted."}), reason: approval_reason() };
    FsChmod(FsChmodInput) => fs_chmod async, "Changes the permissions of a remote path.",
    { server_id: server_id(), path: remote_path(), mode: file_mode() }, { reason: approval_reason() };
    TransferUpload(TransferUploadInput) => transfer_upload async, "Uploads a local file to an allowed remote path.",
    { server_id: server_id(), local_path: string("Local source path."), remote_path: string("Remote destination path.") }, { reason: approval_reason() };
    TransferDownload(TransferDownloadInput) => transfer_download async, "Downloads a remote file to an allowed local path.",
    { server_id: server_id(), remote_path: string("Remote source path."), local_path: string("Local destination path.") }, { reason: approval_reason() };
    ExecCommand(ExecCommandInput) => exec_command async, "Runs a non-interactive remote command subject to the server's policy.",
    { server_id: server_id(), command: string("Command in POSIX shell syntax.") },
    { cwd: optional(string("Remote working directory.")), timeout_secs: optional(integer("Time in seconds (30 by default, effective range 1–300).", u64::MAX)), reason: approval_reason() };
}

fn server_id() -> Value {
    string("ID returned by list_servers.")
}

fn remote_path() -> Value {
    string("Absolute remote path.")
}

fn file_mode() -> Value {
    integer(
        "POSIX mode in decimal (for example 420 for 0644).",
        u32::MAX.into(),
    )
}

fn approval_reason() -> Value {
    optional(string("Reason to show in the approval."))
}

fn edit_schema() -> Value {
    json!({"type": "array", "description": "Replacements, applied in order.", "items": schema(
        &[("old_text", string("Text that must appear exactly once.")),
          ("new_text", string("Replacement text."))], &[]
    )})
}

impl ToolCall {
    /// The server that needs an SSH session for this call. Local metadata never
    /// connects over SSH or opens the interface.
    pub fn session_server(&self) -> Option<&str> {
        Some(match self {
            Self::ListServers(_) | Self::DescribePermissions(_) | Self::GetUiContext(_) => {
                return None;
            }
            Self::FsList(input) => &input.server_id,
            Self::FsStat(input) => &input.server_id,
            Self::FsRead(input) => &input.server_id,
            Self::FsWrite(input) => &input.server_id,
            Self::FsPatch(input) => &input.server_id,
            Self::FsMkdir(input) => &input.server_id,
            Self::FsMove(input) => &input.server_id,
            Self::FsDelete(input) => &input.server_id,
            Self::FsChmod(input) => &input.server_id,
            Self::TransferUpload(input) => &input.server_id,
            Self::TransferDownload(input) => &input.server_id,
            Self::ExecCommand(input) => &input.server_id,
        })
    }
}
