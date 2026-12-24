# Vela MCP

The MCP server runs on Linux, macOS, and Windows. Native end-to-end verification on Windows is still pending.

Windows local scopes accept `/` and `\` separators, `~`, and absolute drive paths (`C:/Projects/**`). Local matching ignores case, and `.ssh` and Vela's configuration directory stay protected. Vela rejects device paths, UNC paths, drive-relative paths, and traversal above the root. Remote paths keep POSIX syntax and remain case-sensitive. Windows rejects remote names containing backslashes because the core adapter treats them as path separators.

On Windows, the default endpoint is `\\.\pipe\vela-mcp-<sid>`. Overrides accept only local pipes under `\\.\pipe\` with a non-empty name containing no separators, NUL, or `..`. A protected DACL grants access only to the current user, and both peers verify each other's process SID. The client uses `SECURITY_IDENTIFICATION` to prevent impersonation. An exclusive first instance rejects occupied endpoints, and each accepted connection opens a new listener before starting the protocol. Client limits, Hello/Welcome, NDJSON frames up to 16 MiB, progress, cancellation, and shutdown match Unix.

Harness paths start at `%USERPROFILE%`: `.claude.json`, `.codex\config.toml`, `.cursor\mcp.json`, `.config\opencode\opencode.json` (or `.jsonc`), and `.gemini\config\mcp_config.json`. `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, absolute `XDG_CONFIG_HOME`, and the legacy `.gemini\antigravity\mcp_config.json` fallback (when `agy` is absent) still apply. `PATH` lookup respects `PATHEXT` (`.EXE;.CMD;.BAT;.COM` by default). Vela registers the executable without a Win32 verbatim prefix so Node and Electron clients can launch it. Vela keeps harness locks in a dedicated temporary directory, so they add no files to the user profile or client directories.

Windows does not use `ControlMaster`. `exec` and exclusive rename start their own `ssh.exe` with no console, TTY, or forwarding, and require a known host key. Cache-only askpass reuses the in-memory password once per process. If the cache is empty or the server rejects it, the call fails without prompting. Interactive connections and terminals keep their normal prompts. Headless mode still supports only SSH agent authentication. In Settings, the endpoint appears as **Local Pipe**.

Run `vela mcp` as your MCP client's stdio process. The client sends one JSON-RPC request per line on stdin and reads responses and notifications from stdout. Vela writes diagnostics to stderr. The server negotiates protocol versions `2024-11-05` and `2025-03-26` and publishes the 15 v1 tool schemas in `tools/list`. See the [MCP stdio transport specification](https://modelcontextprotocol.io/specification/2025-03-26/basic/transports).

```sh
vela mcp [--headless] [--socket <path>] [--config-dir <path>] [--help]
```

- `--config-dir` overrides `VELA_CONFIG_DIR`. Without an explicit directory, Vela loads `servers.toml`, `settings.toml`, and `mcp.toml` from its default config directory. An explicit directory also selects its `known_hosts` file for SSH.
- `--socket` overrides `VELA_MCP_SOCK`. On Unix, the default path is `/tmp/vela-<uid>/mcp.sock`. An override must be absolute and in a private parent directory owned by your user with mode `0700`. On Windows, the named pipe rules above apply.
- `--headless` disables the IPC bridge and GUI launch, even when `headless_ask = "open_vela"`.
- `--help` prints usage to stderr and exits.

## Connect agents

Vela registers a user-level server named `vela` on Linux, macOS, and Windows. The entry points to the canonical absolute path of the running executable. On macOS, that is the binary inside `Vela.app/Contents/MacOS`.

```sh
vela mcp status
vela mcp status --json
vela mcp install --harness claude-code --harness codex --dry-run
vela mcp install --all
vela mcp uninstall --harness cursor
```

`status` lists all five harnesses and, when detected, their config path and entry state. `--json` returns an array with `harness`, `status`, and depending on state, `config_path`, `config_exists`, `entry`, `error` or `reason`, and `snippet`. `install` and `uninstall` accept multiple `--harness` flags. `--all` targets harnesses detected by config file, executable on `PATH`, or macOS app bundle in `/Applications` or `~/Applications`. Command output goes to stdout and diagnostics go to stderr. `vela mcp` without a subcommand still reserves stdout for the MCP protocol.

In `outdated` and `conflict` states, `entry.found` reports the previous executable, the conflicting program, or the host of an HTTP(S) URL formatted as `url: <host>`. Text output prints it under the harness line. Vela truncates it to about 200 characters and strips arguments, environment variables, headers, URL credentials, port, path, query, and fragment. A missing command prints `(no command)`. A URL whose host Vela cannot safely parse prints `url: (no host)`.

We checked the official sources on 2026-11-26. In the table below, `<vela>` stands for the canonical binary path.

| ID | User config | Entry |
| --- | --- | --- |
| `claude-code` | `~/.claude.json` or `$CLAUDE_CONFIG_DIR/.claude.json` | `mcpServers.vela` with `type = "stdio"`, `command = "<vela>"`, `args = ["mcp"]`, and `env = {}`. [Anthropic MCP](https://code.claude.com/docs/en/mcp) · [Override path](https://code.claude.com/docs/en/mcp-quickstart) |
| `codex` | `~/.codex/config.toml` or `$CODEX_HOME/config.toml` | `[mcp_servers.vela]` table with `command = "<vela>"` and `args = ["mcp"]`. [Codex MCP types](https://github.com/openai/codex/blob/main/codex-rs/config/src/mcp_types.rs) · [CODEX_HOME resolution](https://github.com/openai/codex/blob/main/codex-rs/utils/home-dir/src/lib.rs) |
| `cursor` | `~/.cursor/mcp.json` | `mcpServers.vela` with `type = "stdio"`, `command = "<vela>"`, and `args = ["mcp"]`. Vela recognizes `cursor`, `cursor-agent`, and the official `agent` alias that resolves to `cursor-agent`. [Cursor MCP](https://cursor.com/docs/mcp) · [Official installer](https://cursor.com/install) |
| `opencode` | `~/.config/opencode/opencode.json` or `opencode.jsonc`. If `XDG_CONFIG_HOME` is absolute, Vela uses its `opencode/` subdirectory. | In v2, `mcp.servers.vela` with `type = "local"` and `command = ["<vela>", "mcp"]`. If v1 servers already exist directly under `mcp` and `mcp.servers` does not exist, Vela keeps that layout and adds `enabled = true`. [Config](https://opencode.ai/docs/config/) · [MCP v2](https://opencode.ai/docs/mcp-servers/) · [v1 migration](https://opencode.ai/docs/migrate-v1/) |
| `antigravity` | `~/.gemini/config/mcp_config.json` across App, IDE, and CLI. If only the legacy `~/.gemini/antigravity/mcp_config.json` exists and `agy` is not detected, Vela uses that file. | `mcpServers.vela` with `command = "<vela>"` and `args = ["mcp"]`. [Google Antigravity MCP](https://antigravity.google/docs/mcp) · [CLI](https://antigravity.google/docs/install) |

- Installing creates the entry if it is missing. If an existing entry points to an older absolute path whose executable is named `vela` and whose sole argument is `mcp`, Vela updates only the path in `command` (`command[0]` in OpenCode). Custom arguments, extra settings, and Codex subtables stay intact. Any other command under that name requires `--force`. With `--force`, install replaces the whole entry and uninstall removes it. Reinstalling an identical entry leaves the file and its modification time untouched. Uninstalling keeps the file and leaves an empty container when removing its last entry.
- Vela edits JSON by byte offset and uses `toml_edit` 0.25.19 for Codex to preserve key order and formatting. Path-only updates preserve all line endings. Creating, replacing, or removing a TOML entry preserves uniform line endings and normalizes mixed LF/CRLF to LF. Vela creates missing files with minimal content and mode `0600`, inside new directories with mode `0700`. Existing files keep their mode, and Vela writes a backup to `<file>.vela.bak` with mode `0600`. Each write overwrites the previous backup. Symlinks stay intact, and Vela writes both the target file and its backup beside the symlink target.
- Vela edits OpenCode JSONC files, including `.json` files with comments or trailing commas. Comments between entries and string contents (including URLs containing `//` or `/*`) stay intact. Adding a member keeps a trailing comma if the container already used one. Uninstalling a newly added entry restores the original bytes when the container already existed. If installation created a container, uninstalling keeps it. Removing the `vela` entry or replacing it with `--force` may lose the comments inside it.
- Vela leaves a file untouched if it is invalid or has duplicate keys on the edited path. OpenCode requires manual editing when `opencode.json` and `opencode.jsonc` coexist, or when a v1 `mcp.vela` entry shares a file with `mcp.servers`. OpenCode 2.4.2 loads both files and gives JSONC higher priority. Inline or dotted Codex MCP tables also require manual editing. [OpenCode 2.4.2 discovery](https://github.com/anomalyco/opencode/blob/v2.4.2/packages/core/src/config/discovery.ts#L13) · [OpenCode 2.4.2 write selector](https://github.com/anomalyco/opencode/blob/v2.4.2/packages/core/src/config.ts#L510)
- Vela fsyncs temporary files in the same directory and publishes changes atomically. It serializes its own writes and checks size, mtime, and SHA-256 right before publishing. If an external write occurred, Vela rereads, merges, and retries once. A second concurrent change aborts the operation. External processes can still write after the final check.
- `--dry-run` prints a unified diff without creating files, directories, or backups. In compact configs, a changed diff line may include neighboring values on the same line. Tests built with `--features dev` can set `VELA_MCP_HARNESS_HOME` to a temporary absolute directory. That override isolates config paths and disables `PATH` and app bundle detection.

### Exit codes

- `0`: success. `status` also returns `0` when reporting a problem in a config file.
- `1`: operational error, invalid file, or two concurrent modifications detected.
- `2`: invalid usage, including omitting both `--harness` and `--all`.
- `3`: conflict or manual editing required. Multi-harness operations continue through the remaining harnesses and return the highest exit code.

## Policy and connections

MCP access starts disabled. To use headless mode, enable it in `mcp.toml` and configure a server ID from `servers.toml` with `availability = "headless"`, a profile, and the remote paths you want to expose. This example shares `/srv/project/` with the read-only profile:

```toml
enabled = true
headless_ask = "deny"

[servers."server-id"]
availability = "headless"
profile_id = "readonly"
allowed_remote_paths = ["/srv/project/**"]
```

The runtime opens its own SSH sessions only for `headless` servers that use SSH agent authentication. Vela picks the agent socket from the server entry, then the global setting in `settings.toml`, then the first detected Bitwarden socket. OpenSSH falls back to its default resolution if none is set. Headless mode rejects all SSH prompts, including unknown host key confirmation. Control sockets live in private per-connection directories under a process temporary directory that Vela deletes when stdin closes. Rollback backups live in `mcp-rollback/` inside the config directory.

If an IPC server answers at startup, Vela forwards calls over the bridge. With `headless_ask = "open_vela"`, a pending approval or access to an `on_demand_ask` or `connected_only` server can launch Vela. The runtime waits up to five seconds for the IPC endpoint to appear. Once connected, it closes its own SSH sessions, forwards the call for re-evaluation, and keeps using the bridge for later calls. While MCP is enabled, the Vela window runs an IPC broker and reuses its open SSH sessions. It can open an on-demand session after a dedicated connect approval and re-evaluate the operation once connected.

## Moving and deleting remote files

- `fs_move` moves or renames a file or directory. Pass absolute paths for `from` and `to`. Vela normalizes trailing slashes. `to` is the final path and its parent directory must exist. To move `/srv/a.txt` into `/srv/archive`, pass `/srv/archive/a.txt`. If anything already exists at `to`, including a directory or symlink, the call fails. Policy checks both source and destination, including their canonical paths. Vela uses standard SFTP v3 rename. If the server advertises `posix-rename@openssh.com`, Vela opens a second temporary SFTP channel on the same SSH connection to run standard rename. The server must permit moving between both paths. Moving creates no rollback backup.
- `fs_delete` with `recursive: false` (the default) deletes a file or an empty directory. If the directory is non-empty, the call fails and leaves all entries intact. Pass `recursive: true` to delete the whole tree. Rollback backups apply to non-recursive file deletions within the configured limits. Deleting an empty folder creates no rollback backup, because you can recreate it with `fs_mkdir`.

File tools return specific errors for missing paths, occupied destinations, non-empty directories, insufficient permissions, wrong path types, and unsupported server operations. When an SFTP v3 status is ambiguous and Vela cannot distinguish the cause, it returns a generic message. Responses omit raw server diagnostics.

## Host integration

- `harness` exposes `detect_all`, `install`, `uninstall`, and `snippet` for GUI registration. Disk operations are synchronous and take an explicit `HarnessEnv` and canonical `VelaCommand`. Reports include the chosen path, the action, and when applicable, the backup path or dry-run diff.
- `protocol::serve_stdio` runs the server over any `AsyncBufRead` and `AsyncWrite`. `ToolHandler` receives a typed `ToolCall`, the client's declared name and version, and a `ProgressReporter`.
- `ipc::IpcServer::bind` validates the directory, checks each client's UID, and creates the socket with mode `0600` on Unix. It binds and restricts the socket under a temporary `.bind` name in the same private folder, then renames it into place, so clients never see it with wider permissions. Do not use a `.bind` name for your own endpoint. On Windows, it applies the DACL and SID checks described above. Both transports enforce a 16 MiB frame limit. `IpcServer::run` takes the handler and a shutdown future. `IpcClient` keeps a multiplexed connection and sends `Cancel` when a call is dropped.
- The host can evaluate a `ToolCall` against its `Executor` with `ApprovalMode::Normal` and rerun with `ApprovedOnce` after approval. The call future owns its entry in the approval queue. When cancellation arrives or the connection closes, dropping that future removes the entry. An operation already sent to SSH may still finish.
- `headless::McpRuntime` selects and maintains the active mode. It accepts an injectable `VelaLauncher` and exposes `shutdown` to wait for the SSH worker to exit before cleaning up the control directory.

## Interface

| Control | Model | Status |
| --- | --- | --- |
| Local MCP server and IPC/stdio address | `enabled` and `ipc::socket_path` | Implemented |
| Harnesses, detection, and actions | `harness::detect_all`, `install`, `uninstall`, `dry_run`, `force` | Implemented |
| Status, path, executable, and backup per harness | `HarnessStatus`, `EntryState`, `ChangeReport`, `VelaCommand` | Implemented |
| Manual JSON and per-client snippets | `harness::snippet` and canonical command | Implemented |
| Custom harness path | Not supported | Pending |
| When Vela is closed | `headless_ask` | Implemented |
| Hide address and user globally | `hide_server_identity` | Implemented |
| Share open folder | `share_ui_context`, `get_ui_context` tool | Available with GUI bridge |
| Approval timeout | `approval_timeout_secs` | Available with GUI bridge |
| Built-in and custom profiles | `presets` and `profiles` | Implemented |
| Duplication, summary, and in-use profile protection | Editor operations on `profiles` and `servers` | Added |
| Rule selector and simulator | `PolicyEngine` | Implemented |
| Automatic backup, file size, quota, and expiry | `rollback` | Implemented |
| Usage, folder, and clear | `RollbackStore::usage`, `dir`, `clear` | Implemented |
| Availability | `ServerAvailability`; auth from `servers.toml` | Implemented |
| Profile, server alias, and notes | `profile_id`, `alias`, `notes` | Implemented |
| Inherit, show, or hide identity | `hide_server_identity: Option<bool>` | Implemented |
| Remote and local path patterns | `allowed_remote_paths`, `denied_remote_paths`, `allowed_local_paths`, globs | Implemented |
| SSH exec, elevation, and command patterns | `exec_mode`, `sudo`, `allowed_commands`, `denied_commands` | Implemented |
| Input validation, comment-preserving save, and reload | `mcp.toml` editor | Added |

In **Settings > MCP**, **Local MCP Server** enables tool calls and **Connected Agents** summarizes which agents have a Vela entry. With MCP off, `vela mcp` denies all calls, including `list_servers`, with rule `mcp_disabled`. Stdio negotiation stays available and you can still edit other settings. The server menu always has **MCP Access…**. Choose in **Settings > Interface** when a server's header shows its MCP access: always, only when an agent can use the server (the default), or never.

In **Behavior & Privacy**, **When Vela Is Closed** lets you deny pending approvals or try to launch Vela. Headless mode denies the operation if the bridge does not appear. **Approval Timeout** offers 1, 3, or 5 minutes, defaulting to 3. **Hide Server Addresses** limits shared identity to server ID, alias, and notes. **Share Active Folder** controls whether `get_ui_context` exposes the active server and remote folder. It never exposes disabled servers. Toggles and selectors stay disabled while Vela loads or saves, and after a config conflict until you reload.

**Connect Agents...** lists the five clients. **Configured** lets you remove the entry, **Detected** lets you add it, and **Update Available** updates the executable path. **Conflict** asks you to confirm replacement. **Not Found**, **Invalid File**, and **Unreadable** report the state. **Manual Setup** shows the reason and a copyable snippet. Checking a row shows the pending action beside its detected state. **View Changes** shows a summary and a colorized dry-run diff. **Apply** runs the selected operations in the background, keeps the list visible with controls disabled, and re-detects before showing the result and any `.vela.bak` path. If no client is detected, the installer shows where to find the manual JSON config. **Cancel**, Escape, and clicking the backdrop close the installer without applying changes.

### Permission profiles

Choose a built-in level or a custom profile. **New Profile…** starts from a built-in level, and **View > Duplicate…** copies one for editing. You cannot delete a custom profile in use. New servers start with **Read Only** and access **Off**.

| Category | Read Only (`readonly`) | Ask Before Changes (`supervised`) | Read & Write (`development`) |
| --- | --- | --- | --- |
| Look around | Allow | Allow | Allow |
| Change files | Never | Ask | Allow |
| Delete & permissions | Never | Ask | Ask |
| Other commands | Never | Ask | Ask |
| sudo | Never | Never | Ask |

- **Read Only.** Browses and reads files and runs checks like df, du or ps aux. Never changes anything.
- **Ask Before Changes.** Reads and runs checks freely. Asks you before any change or other command.
- **Read & Write.** Creates, edits and moves files freely. Asks before deleting, other commands or sudo.

The editor groups listing, attributes, reading, downloads and checks under **Look around**. **Change files** includes writing, patching, creating folders, moving and uploading. **Delete & permissions** covers delete and chmod. Choose **Allow** or **Ask** for Look around. The other categories also offer **Never**. A category shows **Mixed** when its operation decisions differ. Expand **Advanced** to edit individual operations, command lists and path rules.

#### Checks

Checks report system state and can include service logs. Arbitrary file-content commands such as `cat`, `sed`, `awk`, and filters with file operands use **Other commands**. So do `env`, `printenv` and `docker inspect`.

| Area | Check commands |
| --- | --- |
| Disk and files | `df`, `du`, `lsblk`, `findmnt`, `stat`, `ls`, and `find` without `-exec`, `-execdir`, `-ok`, `-okdir`, `-delete`, `-fprint`, `-fprint0`, `-fprintf` or `-fls`. Options that read operand lists from files are excluded. |
| Processes and memory | `ps` without the BSD `e` modifier (as in `ps auxe`, which prints process environments), `pgrep`, `free`, `uptime`, `vmstat`, `nproc`, `lsof`, and `top` with both `-b` and `-n N`. |
| Services and logs | `systemctl status`, `is-active`, `is-enabled`, `is-failed`, `list-units`, `list-unit-files` and `list-timers` (not `show`, which prints unit environment variables). Also `journalctl` without state-changing flags, `docker ps`, `logs`, `images`, `stats --no-stream`, `compose ps`, and `nginx -t`. |
| Network and system | `ss` without `-K` or `--kill`, `ip addr\|address\|a\|route\|r\|link\|l` with optional `show` or `list` and leading `-br`, `-4`, `-6` or `-j`. Also `uname`, `id`, `whoami`, `which`, `hostname` with reporting flags only, `date` with no arguments or a single `+FORMAT`, and `dmesg` without console-control or clear flags. |

A pipeline starts with a check. Later stages may be checks or stdin filters: `sort`, `uniq`, `head`, `tail`, `wc`, `grep` (including `egrep` and `fgrep`), `cut`, `tr` and `column`. Filters use supported options and take no file arguments. For example, `head` and `tail` take a count such as `-20` or `-n 20`, `grep` takes one pattern and no recursive or pattern-file flags, and `sort` has no output-file option. `du -sh /var/* 2>/dev/null | sort -h | head -20` is a check. The supported redirections are `2>/dev/null`, `>/dev/null` and `2>&1`. Command substitution, chaining, other redirections and syntax that could add command arguments use Other commands.

Checks can report on the entire server, regardless of shared folders. Vela blocks path operands of disk and file checks that match the critical, profile or server denylist, including denied directories themselves. It compares the text of the command operands. The shell still resolves its own globs and symlinks. Hard command blocks, profile and server command denylists, and the `sudo` policy take precedence over checks.

#### Other commands and existing configs

The built-in levels use empty command allowlists. In TOML, `exec_mode` still supports all five modes:

| TOML value | Other commands category | Effect |
| --- | --- | --- |
| `disabled` | Never | Blocks other commands. |
| `allowlist_only` | Never | Allows listed commands and blocks unlisted commands and shell operators. |
| `allowlist` | Ask | Allows listed commands and asks for unlisted commands and shell operators. |
| `ask_all` | Ask | Asks for every other command. |
| `allow_except_denylist` | Allow | Allows commands outside the blocked lists. |

The category controls save `allowlist_only`, `allowlist` or `allow_except_denylist`. An explicit `checks` value sets the decision for checks. If omitted, `disabled` denies checks, `ask_all` asks, and other modes allow them.

When upgrading schema v1, a server with no remote folder rules and no profile defaults gets `/**`. The removed `diagnostics` preset migrates to `readonly`. A stored custom profile with the `diagnostics` ID keeps its name and assignments. The earlier `production_protected` migration still maps server assignments to `supervised` and renames a stored profile when that ID is unused. Vela applies migrations in memory and writes them on the next normal save.

Open **Test a Rule** at the bottom of the card to evaluate the same policy assuming a connected server and an active GUI. If you pick a server, the simulation includes its rules. It evaluates raw input paths and skips remote symlink resolution and temporary grants.

Open the access sheet from **MCP Access...** in the server's menu (right-click the server, or **⋯** in its header) or from the shield button **MCP: Read Only** (or the assigned profile) in the session header and server details. By default the button shows only when the server has a usable permission profile. **Settings > Interface > MCP Access in the Header** changes that to **Always**, which shows **MCP: Off** when the server or global switch is off, or **Never**. **Agents**, approvals and activity show in every case. Hovering shows the full profile name or the reason for **Off**. In a session, **Agents** (with an activity icon to distinguish it from the **MCP** shield) appears beside **MCP** when there is activity.

When space is tight, **Agents** and then **MCP** shrink to icons with tooltips, and the shield is crossed out while MCP is off. Vela never hides either one for lack of room. **Agents** keeps its count of pending requests, or else of temporary approvals. See [Server header](SERVERS.md#server-header).

**Access** controls when agents can connect. **Unattended** requires SSH key authentication and still requires approval for elevation. **Permission** shows the five effective category decisions, including server overrides for Other commands and sudo. Agents can see this information with `describe_permissions`, alongside the supported checks, shared folders and detailed rules.

**Folders** controls where remote file tools can operate. **Entire Server** saves `/**`. **Only These Folders** shows the allowed-path editor. Explicit server folders take precedence over profile defaults. If a server has no explicit folders, its profile defaults apply. Vela denies remote operations outside the shared folders with `outside_shared_folders` unless an exact saved or temporary approval covers the operation and destination. Local transfer paths outside the local scope still ask. Denylists and explicit operation denials remain in force regardless of grants.

**Advanced Settings** contains the command mode and sudo overrides, command and path denylists, local transfer paths, privacy, notes and saved rules. Press **Add** or **Enter** to add a pending pattern before saving. Remote path patterns must be absolute or start with `**/`. Local patterns also accept `~/`. Vela's configuration directory, including `mcp.toml`, stays protected even under a broad local scope. Agents can read the notes through `list_servers`.

**Advanced & Storage** shows backup status and disk usage. Expanding it reveals **Rollback Backups** to toggle backups, check usage, and set per-file size, quota, and expiry in **Limits...**. **Open Folder** opens `mcp-rollback` and **Clear...** deletes backups after confirmation. **Local Socket** (Unix) or **Local Pipe** (Windows) displays the local endpoint and stdio transport.

Configuration uses schema v2. Global settings save immediately on change. Sheets and editors save when you click **Save**. Vela edits TOML with `toml_edit`, preserves key order and comments on edited entries, and validates the document before publishing it via atomic rename from a `0600` temporary file. If the file changed since it was read, the window reports the conflict and offers **Reload**.

A running `vela mcp` process rereads `mcp.toml` at the start of every tool call in headless mode. Published changes apply on the next call without restarting or waiting for a poll interval. If the file is invalid, Vela denies the call. In bridge mode, the client also checks the global switch before forwarding. Saves in **Settings > MCP** and **MCP Access...** update the live broker. Turning MCP off or closing Vela closes the listener and cancels waiting requests.

### Approvals

Hovering over the operation shows the full path or command. For moves and transfers, **From** and **To** label source and destination. Transfers also mark which path is local and which is remote. Control characters and directional marks render as visible escapes such as `\u{202e}`. Screen readers receive the full text as well.

The approval panel appears in the bottom-right corner without taking focus. From top to bottom, it shows:

1. The agent and server.
2. A one-sentence description of the operation with an icon (write, delete, command, upload, download, connect).
3. The monospace target.
4. The agent's reason.
5. Warnings.
6. A diff or command preview.
7. The backup note.
8. The remaining time.

Deletions and danger warnings, such as `sudo`, use the danger tone. When Vela is in the background, the native notification includes only the agent name, operation, and server. Clients that request progress receive updates while waiting. When a call is canceled, disconnects, or times out, Vela removes and logs the approval. The panel keeps the visible request and its draft reason when another queued request is removed. If the visible request itself is removed, the panel moves to the first remaining request and discards the draft.

The panel guards against accidental approvals:

- **Deny** sits at the leading edge and denies in one click. It uses a close icon and an unfilled danger style. The three grant buttons sit grouped at the trailing edge, separated from **Deny**. If they do not fit on one row, the entire grant group wraps to a second trailing-aligned row without mixing with **Deny**.
- No button is the default. Enter never approves anything. Inside the reason field, Enter denies.
- For 700 ms after a request appears, or after switching requests with **Previous** or **Next**, the grant buttons stay dimmed and ignore clicks. **Deny** works immediately.

The grant buttons, from inner to outer, are:

- **Always Allow** saves a rule for that exact operation in the server's MCP settings after the operation completes. Remove it in **MCP Access... > Advanced Settings > Saved Approval Rules**. The rule binds to the operation and canonical target, including a command's working directory if specified. It also applies while Vela is closed on **Unattended** servers, before checking whether any approval remains pending. Policy blocks and Edits conflicts still take precedence.
- **Allow This for 15 Min** grants a temporary approval for the same operation and target. Revoke it early in **Agents > Temporary Approvals**.
- **Allow Once** re-evaluates the request and applies the decision to that single call. If the target, diff, command, or risk changes, Vela asks again.

**Add Reason...** opens an optional reason field returned to the agent. While the field is open, **Deny** sends that text, as does pressing Enter inside the field. Escape closes the field, restores previous focus, and leaves the request pending.

### Activity, temporary approvals, and rollback

**Agents** opens the in-memory log of the last 200 operations and lists connected clients. The header button shows the pending approval count and, with a clock icon, the active temporary approval count when non-zero. Filters narrow the list by status or rollback availability. **Restore** restores a valid backup into the server's active session and refreshes the remote view. **Activity**, at the bottom of a server's page, lists the pending approvals, temporary approvals and recent operations of every server too. When a remote edit's pending local changes block an operation, including `transfer_upload`, Vela logs it and shows a workspace warning.

**Temporary Approvals** lists active grants from **Allow This for 15 Min**: server, operation, target (hover for full path or command), remaining time, and a **Revoke** button for that entry. The section hides when empty. Each grant covers only the exact operation and target and never changes the server profile. **Disconnect Agents** cancels pending approvals, disconnects current IPC clients, and revokes all temporary approvals. Clients can reconnect to the broker while MCP stays enabled. Operations already sent to SSH before the disconnect may still have taken effect.
