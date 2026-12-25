# Vela

Read [continuity](.agent/CONTINUITY.md) for the current scope and pending decisions.

## Build workflow

- Use disposable containers for Linux compilation and checks. Run one build at a time. Keep build artifacts in the container or in a single task-owned temporary directory, and remove it only once the complete feature or task is finished, never between commands or edit iterations.
- For Rust, use all available CPU cores (Cargo's default, without limiting `CARGO_BUILD_JOBS`) and reuse one `CARGO_TARGET_DIR` across the entire task (e.g. `/tmp/vela-target-<task>`) with Cargo's default incremental compilation so dependencies and workspace crates are not rebuilt from scratch on every command. Only apply `CARGO_INCREMENTAL=0` if doing a final clean release build, and delete `CARGO_TARGET_DIR` once at the very end of the completed feature/task to reclaim disk space. The Rust toolchain is pinned in `rust-toolchain.toml` and Rune in `crates/vela-app/Cargo.toml`.
- Run desktop integration checks from a regular graphical session on the target OS. Linux headless checks cannot establish Dolphin or Finder compatibility.
- See the [file handoff probe](probes/file-handoff/README.md) for current build and test commands.
- Design and review all UI with the [Heyrico UI skill](.agent/skills/heyrico-ui/SKILL.md). Read it before changing any view, and pass it to delegated UI work.
- When orchestrating or delegating agents, work only on Git branches in the project checkout. Do not create or use git worktrees.

Run these commands from the repository root in a graphical session, reusing the same task-level `CARGO_TARGET_DIR` throughout the feature and deleting it only when the whole task is done:

```sh
# Create once per feature/task and reuse across all edit/check/test/build commands:
export CARGO_TARGET_DIR="/tmp/vela-target-<task>"

python3 scripts/rune-source.py   # prepares the patched Rune source; does nothing when up to date
cargo check --workspace
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release
"$CARGO_TARGET_DIR/release/vela"

# Only after the complete feature/task is finished and verified:
rm -rf -- "$CARGO_TARGET_DIR"
```

Set `VELA_TRACE_STARTUP=1` on the executable command to print the time until the first frame is drawn, on the CPU or the GPU. See [Startup time](docs/RUNE_MIGRATION.md#startup-time).

Run the core SSH/SFTP tests as a regular user with `cargo test -p vela-core` and the same disposable target settings. The integration fixture starts `/usr/sbin/sshd` on loopback and uses temporary keys, a private `ssh-agent`, and isolated client configuration and known hosts. The password case is ignored by default and takes `VELA_TEST_PW_HOST`, `VELA_TEST_PW_PORT`, `VELA_TEST_PW_USER` and `VELA_TEST_PW_PASSWORD` for the Linux password-enabled fixture.

`vela-core` enables its `desktop` Cargo feature by default. It includes the system OpenSSH connection path (`Client`), askpass, agent sockets, desktop configuration/appearance/settings, external editing, updater, process statistics and local trash. `vela-app` and `vela-mcp` use these default features. With `default-features = false`, callers can open an authenticated, host-verified SFTP subsystem themselves and pass its reader, writer and optional `KexInfo` to `Session::from_stream`. The constructor starts the same dedicated Tokio worker and serve loop as desktop sessions. SFTP operations, transfer queues, local filesystem helpers, remote path handling and key exchange classification remain available. Disconnect closes SFTP and drops its streams while the caller owns the SSH connection. Keep any runtime driving those streams alive. System SSH exec and exclusive rename are unsupported on stream sessions. `terminal_command` requires a desktop SSH session and panics on stream sessions.

CI's **Android core (no default features)** job checks `cargo check -p vela-core --no-default-features --target aarch64-linux-android --locked` and host `cargo clippy -p vela-core --no-default-features --all-targets --locked -- -D warnings` with Rust 1.99.1. The existing workspace tests also cover listing through a caller-created SFTP stream in the loopback SSH fixture. For the transport-feature task, verification runs only in GitHub Actions: do not run local builds, Cargo, Rust tools or containers.

Benchmark large-file SFTP transfers (upload, download, relay and in-place overwrite, with optional latency and rate emulation) against the same loopback fixture. They are ignored by default and take `VELA_BENCH_MIB`, `VELA_BENCH_DIR` and `VELA_BENCH_SCENARIOS`; see [docs/PERFORMANCE.md](docs/PERFORMANCE.md). Remove `VELA_BENCH_DIR` when the task is done.

```sh
VELA_BENCH_DIR=/var/tmp/vela-bench-sftp VELA_BENCH_MIB=1024 \
    cargo test --release -p vela-core --test sshd benchmark_large_file_throughput -- --ignored --nocapture
```

Run the local PTY test without loading the user's terminal configuration or starting SSH. Use the same disposable Cargo target settings as above.

```sh
cargo test -p vela-terminal engine::tests::pty_output_reaches_grid_and_can_resize
```

The terminal engine (grid, PTY, colours, imported terminal configuration and key/mouse escape encoding) lives in `crates/vela-terminal`, with no GUI dependency. The app converts its input events to its `input` types and calls `vela_terminal::hooks::install` once at startup for the monospace fallback, family comparison, dev log and `VELA_DEV_TERMINAL_CONF` override.

## Rune

The desktop UI is `crates/vela-app` (binary `vela`), built on [Rune](https://github.com/anomalyco/rune). Rune is pinned by git `rev` in `crates/vela-app/Cargo.toml` and built with the patches in `docs/upstream/`. Run `python3 scripts/rune-source.py` (Python 3 and Git) once before building the workspace, and again after pulling a new pin or patch. It prepares the patched checkout in `.rune/` and the `.cargo/config.toml` that points Cargo at it (both gitignored). If the checkout is missing or stale, the build stops and prints that command. `vela-core`, `vela-terminal`, `vela-mcp` and `vela-mcp-host` have no UI dependency and build without it.

Vela uses Rune's latest commit plus our patch. Bump with `python3 scripts/rune-source.py --bump`. At each bump, test the drop from Dolphin on Hyprland with `--unpatched`, and delete the patch once upstream works. See [Bumping Rune](docs/RUNE_MIGRATION.md#bumping-rune). [docs/RUNE_MIGRATION.md](docs/RUNE_MIGRATION.md) also records the visual decisions of the move from GPUI, its memory findings, what is still unverified and the [manual checklist for macOS and Windows](docs/RUNE_MIGRATION.md#manual-checklist-for-macos-and-windows).

- UI tests run on Rune's headless runtime (`cargo test -p vela-app`). Wait for background results with `settle(...)`, never with a fixed number of `frames`. The terminal and Files tests run real PTYs and a real SFTP session over the system `sftp-server` on a socket pair, and skip without it. Run tests with `SSH_AUTH_SOCK` unset, so that nothing asks your agent.
- The MCP broker, its models and their text live in `crates/vela-mcp-host`. A development run with MCP on listens on the default socket of your real Vela unless `VELA_MCP_SOCK` names another one in a private (0700) directory. Always set it, with `VELA_CONFIG_DIR` and `VELA_MCP_HARNESS_HOME`.
- File drops and drags offer Copy only, in both directions. Never accept or offer Move: Hyprland reports Move for a plain Dolphin drag, and accepting it lets Dolphin delete the original.

## Manual SSH fixture

Run `scripts/dev-sshd.sh` in a terminal as a regular user. It needs system OpenSSH, `nc` and Python 3. Enter the printed host, port, user, public key and agent socket in the server form. Ctrl+C stops the loopback server and its private agent and removes their temporary files.

User themes are in `themes/<id>.toml` under the configuration directory. `settings.toml` stores the color scheme, the glass settings, the remote editor and these keys:

- `light_theme` and `dark_theme`: the selected theme IDs.
- `agent_socket` (optional): the global SSH agent socket. Without it Vela uses the detected Bitwarden socket.
- `external_terminal` (optional): the external terminal.
- `terminal_config` (default `"auto"`): the integrated terminal's configuration source. Click Reload in Settings → Terminal to reread the configuration. See [supported terminals and keys](docs/TERMINALS.md).
- `terminal_font_size` and `terminal_copy_on_select` (optional): overrides for the integrated terminal.
- `terminal_colors`: `"theme"` (the default) or `"imported"`, with `"kitty"` accepted as a legacy alias. With `"theme"` the terminal follows the Vela theme, in light and dark, and what a theme leaves out of `[light.terminal]`/`[dark.terminal]` comes from its other colors. Vela uses theme colors while imported colors are unavailable and keeps the saved choice.
- `include_prereleases` (default `false`): the update channel in Settings → Updates.
- `server_list`: how the sidebar lists servers, set in Settings → Interface. `"detailed"`, the default, puts `user@host` on a second line, and `"compact"` uses one line each. An unknown value counts as the default.
- `mcp_header`: when a server's header shows its MCP access, set in Settings → Interface. `"always"` shows it also while MCP is off, `"active"`, the default, only with a usable permission profile, and `"never"` hides it. An unknown value counts as the default. The Agents button, approvals and activity do not depend on this key.

Settings opens as an animated modal over the workspace (Cmd/Ctrl+`,`, or the sidebar button) with a searchable nav column on the left and one section per page on the right: Appearance, Interface, SSH Agent, Editor, Terminal, MCP and, pinned at the bottom, Statistics and Updates. The selected section is remembered for the session. Typing in the search opens the first matching section and keeps the focus in the field. Updates shows the status of the last or current check and has Check Now. Esc closes the innermost layer first (dropdown, theme editor or picker, then the search text) and then the modal. Clicking the backdrop does the same. Reduce motion makes it open and close instantly.

Statistics shows live CPU and memory, with one-minute graphs, for Vela plus the `ssh` processes it starts (each direct `ssh` child and everything below it, such as askpass helpers). It groups them per connection by the PIDs Vela holds (master, SFTP channel, terminals) and puts anything else, such as one-off MCP commands, under Other. CPU is a share of one core (100 % is one fully used core, like `top`). Memory is resident memory from `/proc/<pid>/statm` on Linux, `ri_phys_footprint` (Activity Monitor's Memory) on macOS and the working set on Windows. It samples once a second off the UI thread only while that page is open, and stops when another section is selected or the modal closes. The sampler is in `vela_core::usage`.

Use an isolated configuration directory for development runs. The `dev` Cargo feature enables these environment variables in both debug and release binaries.

- `VELA_MCP_HARNESS_HOME=<absolute path>` gives Connect Agents and `vela mcp status|install|uninstall` an isolated harness home with no inherited harness path overrides, PATH probes, or application probes. Use a temporary directory for registration tests. See the [MCP guide](docs/MCP.md).
- `VELA_CONFIG_DIR` sets the directory for `servers.toml` and the OpenSSH `known_hosts` file.
- `VELA_DEV_AUTOCONNECT` connects to the server with the given display name after loading the list.
- `VELA_DEV_LEFT=<display name>` chooses another saved server for the left pane after autoconnect. The right pane keeps the autoconnected server.
- `VELA_DEV_VIEW=terminal|both` opens the Terminal view or the Both view (files above the terminal) after autoconnect.
- `VELA_DEV_TERMINAL_TABS=<1-32>` opens that many SSH tabs with `VELA_DEV_VIEW` for layout captures.
- `VELA_DEV_TERMINAL_INPUT=<text>` sends the text once after starting a terminal. It decodes `\n`, `\r` and `\\`.
- `VELA_DEV_TERMINAL_CONF=<id>:<path>` overrides file discovery for that configuration source. `VELA_DEV_KITTY_CONF=<path>` remains an alias for the Kitty override.
- `VELA_DEV_TERMINAL_ROOT=<absolute path>` replaces the external-terminal detection roots. On Linux it takes a directory of executable files. On macOS it takes a directory of app bundles. Combine it with `VELA_DEV_EDITOR=none` when using fake launchers for captures.
- `VELA_DEV_TERMINAL_FONT_SIZE=<pt>` sets the initial terminal font size in points (clamped to 6 to 48) for captures, without physical keys. Reset still returns to the imported font size or Vela default.
- `VELA_DEV_KEX=pq|classical|unknown` replaces the negotiated key exchange shown by the connected header's security indicator with a sample (mlkem768x25519-sha256, curve25519-sha256 with an explicit MAC, or none) for captures. The real value is still logged.
- `VELA_DEV_LOG=1` prints connection results, listing durations, visible row counts, transfer events, native file-drag payload decisions and remote-edit watcher, debounce and upload decisions to stderr. Font-size changes print `Terminal: font size <n>`. Each connection prints `Connection: kex <algorithm> (post-quantum|classical)`, or `Connection: kex unknown` when OpenSSH did not report it. It also prints a `[keys]` line for each keystroke with its action (or `none`) and the contexts it applies in (`Workspace`, plus `Terminal` when one has focus), to diagnose key routing. Keys that a file list handles print `none`. When a terminal loads its settings it prints `Terminal: config <path or none>; font_family <configured family>; resolved <family>; installed <yes/no>`. Cut and paste print `Finder cut: <n> paths`, `Finder cut: cleared` and `Finder paste: cut <Move|SameFolder|IntoItself|OtherFilesystem>`. Settings → Statistics prints `Statistics: sampling started` and `Statistics: sampling stopped`, and one `Statistics: total …; vela …; ssh <n> processes …` line per sample, with memory in bytes.
- `VELA_DEV_THEME=light|dark` overrides system appearance as seen by Vela in System mode.
- `VELA_DEV_THEME_ID=<id>` overrides both themes for the run without saving. Use `VELA_DEV_THEME_ID=<light>,<dark>` to set them independently.
- `VELA_DEV_SETTINGS=appearance|interface|agent|editor|terminal|updates|mcp|statistics` opens Settings on startup and selects that section in the modal's nav column (Appearance, Interface, SSH Agent, Editor, Terminal, Updates, MCP or Statistics). Esc closes Settings, also with `VELA_DEV_VIEW=terminal`. A terminal starts its `ssh` only once the window is visible. `terminal-menu` and `terminal-config-menu` select Terminal and open the corresponding dropdown; in a window short enough that the page scrolls, `terminal-config-menu` opens Above. `VELA_DEV_SETTINGS=focus-moon` selects Appearance and focuses the Vela moon orb. `VELA_DEV_SETTINGS=delete:<id>` selects Appearance and opens the confirmation for a user theme. `VELA_DEV_SETTINGS_SEARCH=<text>` fills the nav search field on open and selects the first match, for captures of the filtered nav and its "No matching settings" state.
- `VELA_DEV_MCP_VIEW=harnesses|server:<display name>` opens the agent installer or the server's MCP access sheet on startup. `VELA_DEV_MCP_ADVANCED=1` also expands Advanced Settings in the server sheet. Use a temporary `VELA_CONFIG_DIR` and `VELA_MCP_HARNESS_HOME`. With `harnesses`, `VELA_DEV_MCP_DIFF=<harness-id>` marks a supported change and opens its dry-run diff.
- `VELA_DEV_EDITOR_PICKER=1` shows the Editor picker on Linux for layout captures. `VELA_DEV_EDITOR_ROOT=<absolute path>` supplies a directory holding fake `.app` bundles (Visual Studio Code.app, Cursor.app, Zed.app, Sublime Text.app, BBEdit.app, Nova.app, TextEdit.app) for the picker's detection; launching is unchanged.
- `VELA_DEV_PROMPT=password-rejected` opens a fake Password prompt for destination `example` in the rejected state, so "The server rejected the password." is shown under the field.
- `VELA_DEV_FORM_FILE=<path>` opens the new form in file-key mode with that public key chosen, for key-row captures. `VELA_DEV_FORM_KEY=<comment>` preselects the agent key with that comment. `VELA_DEV_FORM_ADVANCED=1` opens "Advanced Options" and `VELA_DEV_FORM_PASSWORD=1` starts the form in password mode. `VELA_DEV_FORM_ICONS=1` opens the icon picker with the form.
- `VELA_DEV_AGENT_EDIT=1` opens the inline socket editor in Settings (SSH Agent section). `VELA_DEV_EDITOR_MENU=1` opens the editor dropdown after the first frame, attached to its button; it selects the Editor section. `VELA_DEV_EMPTY_CONFIRM=1` opens the "Clear edit copies?" confirmation.
- `VELA_DEV_SETTINGS=create|editor:<id>|picker:<token>` selects Appearance and opens the theme editor, anchored to the right inside the Settings modal, or opens a color picker for a new theme, for example `picker:accent`. `create:terminal`, `create:contrast` and `create:dark` show the advanced terminal group, a low-contrast text warning and the dark draft preview.
- `VELA_DEV_PATH_INPUT=<text>` fills and focuses the path bar after the initial listing, opening directory suggestions. Works in local panes and with `VELA_DEV_AUTOCONNECT` for remote panes.
- `VELA_DEV_LOCAL_ROOT=<absolute path>` overrides the local pane's starting folder.
- `VELA_DEV_REMOTE_DELAY_MS=<milliseconds>` delays each remote listing asynchronously.
- `VELA_DEV_EXPAND=<relative path>[,...]` opens the named folders and their ancestors in the initial remote tree.
- `VELA_DEV_WINDOW_WIDTH=<pixels>` requests an initial width of at least 640 logical pixels for layout checks. The window manager may override it.
- `VELA_DEV_WINDOW_FLOAT=1` asks for a floating window, to keep the requested width under a tiling window manager. Hyprland ignores it; see the exec rule below.
- `VELA_DEV_HIDE_SIDEBAR=1` starts with the sidebar hidden for layout checks.

- `VELA_DEV_TRANSFER=<upload|download>:<absolute source>:<absolute destination>` enqueues one transfer after autoconnect. Conflicts use the usual dialog.
- `VELA_DEV_TRANSFER_DELAY_MS=<milliseconds>` waits after autoconnect before enqueueing that transfer.
- `VELA_DEV_TRANSFER_EXPANDED=1` opens Activity at launch.
- `VELA_DEV_COPY=<absolute remote path>[,...]` prepares a remote clipboard copy using the regular F4 transfer after autoconnect.
- `VELA_DEV_PASTE=remote` runs the remote paste action after autoconnect.
- `VELA_DEV_STAGING_ROOT=<absolute path>` isolates the Finder staging cache for development.
- `VELA_DEV_DROP_HIGHLIGHT=1` previews an external drag over the remote root without submitting a drop.
- `VELA_DEV_MARQUEE=<local|remote>:<from relative path>:<to relative path>` shows a frozen selection box over the named rows after listing, for local or remote captures.
- `VELA_DEV_FILE_DRAG=<local|remote>:<source relative to the pane root>:<hover relative path or "." for root>` previews the internal drop target after listing, with no drag chip or spring-loading. For local previews, `VELA_DEV_EXPAND` also opens the named folders in the local tree.
- `VELA_DEV_FILE_STATE=<local|remote>:<delete|rename|menu|source|filter-<text>|permissions|permissions-advanced|permissions-all>` selects the first entry and opens the given state for visual checks. The delete trigger only opens the confirmation. `source` opens the menu of the pane's source and `filter-<text>` filters the list by that text. `permissions` opens the Permissions dialog, `permissions-advanced` also expands its Advanced section and `permissions-all` selects every listed entry first, for multi-selection captures. The three permissions states work in remote panes only and never apply. Combine them with a saved server's `initial_remote_path` to choose what the first entry is. The `local` ones also work for a selected server that isn't connected, without `VELA_DEV_AUTOCONNECT`.
- `VELA_DEV_EDIT=<absolute remote path>` opens a remote edit after autoconnect.
- `VELA_DEV_EDITOR=none` suppresses editor and external terminal launches for unattended runs.
- `VELA_DEV_EDIT_VIEW=popover|settings` opens Activity at launch or opens Settings on startup for visual checks.
- `VELA_DEV_SERVER_STATE=connecting|connecting-cancel|error|error-details|error-auth` puts the selected server into a visual state after loading the list, without opening SSH: a spinner (with or without "Cancel"), `ConnectFailed` with sample stderr collapsed or expanded inside the error banner, or `AuthFailed` with "Edit Server". Use `VELA_DEV_THEME=light|dark` and `VELA_DEV_REDUCE_MOTION=1` for deterministic captures.
- `VELA_DEV_UPDATE_STATE=checking|available|confirm|installing:<pct>|error` previews the updater without checking for releases. The launch update check is skipped while a preview is active. `available` includes a sample changelog and `confirm` also opens the confirmation dialog. `VELA_DEV_UPDATE_URL`, `VELA_DEV_UPDATE_PUBKEY` and `VELA_DEV_UPDATE_VERSION` override the release endpoint, Ed25519 public key and current version for end-to-end dev runs.
- `VELA_DEV_MCP_LIVE=patch|exec|upload|guard|delete|conflict|activity` shows the live MCP controls with sample data. `patch` shows the first of two approvals with a unified diff. `exec` shows the second approval with sudo and shell chaining warnings, the optional denial reason open, and two temporary approvals active alongside the pending count. `upload` shows a transfer approval with long paths. `guard` is the same approval held in its first 700 ms, with the grant buttons dimmed. `delete` shows a recursive delete in the danger tone. Hover over its operation line to see both paths. `conflict` shows the warning about a blocked operation. `activity` opens the activity popover with two temporary approvals and rollback entries. These previews require an isolated `VELA_CONFIG_DIR` with a saved server and leave the IPC listener off.
- `VELA_DEV_FORM=new` opens the new-server form at startup. `VELA_DEV_FORM=edit:<display name>` opens the edit form of that server. `VELA_DEV_FORM=duplicate:<display name>` opens the add-server form prefilled from that server with ` duplicate` appended to its name.
- `VELA_DEV_ROW_MENU=<display name>` selects that server and opens its floating right-click menu at the centre of its row.
- `VELA_DEV_SERVER_MENU=1` opens the header's **⋯** menu once a server connects, with `VELA_DEV_AUTOCONNECT`.
- `VELA_DEV_SSH_CONFIG=<absolute path>` replaces `~/.ssh/config`, for the hosts offered without saved servers and as `ssh -F` for every connection. `~` and relative includes start in its folder. With a custom `VELA_CONFIG_DIR` and without this variable no hosts are offered, so a development run never lists the real ones. See [First server](docs/SERVERS.md#first-server).
- `VELA_DEV_PALETTE=<text>` opens Go to (Ctrl+K) with that text, after autoconnect when there is one. An empty value opens it without a search. See [Go to](docs/SERVERS.md#go-to).
- `VELA_DEV_SERVER_SEARCH=<text>` fills the server list's search. `VELA_DEV_SERVER_ACTIVITY=<display name>:<failed|unuploaded|percentage>[,...]` shows that activity on those rows, for example `web-1:35,web-2:failed`. Set the row style with `server_list` in the temporary `settings.toml`. See [Server list](docs/SERVERS.md).
- `VELA_DEV_DRAG=<display name>:<dy>` shows that server's card dragged `dy` px from its slot, with the other cards making room, and holds it there for visual checks.
- `VELA_DEV_GLASS=<chrome>,<content>` enables frosted glass for the run with opacity percentages from 30 to 100, for example `70,92`. The override stays out of settings.toml.
- `VELA_DEV_REDUCE_TRANSPARENCY=1|0` overrides the system "Reduce Transparency" setting. When enabled, the app uses an opaque window and disables the glass sliders.
- `VELA_DEV_REDUCE_MOTION=1|0` overrides the system "reduce motion" setting. Animations render their end state when it is on.
- Server forms list the keys of the agent socket in their Socket field, or else the first Bitwarden socket under `$HOME`. To check the picker without the real Bitwarden, set `HOME` to a temporary directory holding a `.bitwarden-ssh-agent.sock` symlink to the fixture agent, or a stale socket for the unavailable state.
- With a custom `VELA_CONFIG_DIR`, remote edits use its `edit-cache/` directory.

For example, from the repository root in a graphical session (reusing the task's `CARGO_TARGET_DIR`, and deleting `CARGO_TARGET_DIR` and temporary configs only at the end of the complete task):

```sh
export CARGO_TARGET_DIR="/tmp/vela-target-<task>"
config_dir="$(mktemp -d /tmp/vela-config.XXXXXX)"

cargo build --release --features dev
VELA_CONFIG_DIR="$config_dir" VELA_DEV_LOG=1 "$CARGO_TARGET_DIR/release/vela"

# Clean up temporary config after the run; remove $CARGO_TARGET_DIR only when the full task is done:
rm -rf -- "$config_dir"
```

## Linux (Arch, Wayland)

Build in a disposable `archlinux:latest` container when Podman or Docker is available, mounting the repository at `/src` and using a container-only target directory. The build needs a C toolchain, Git and Python 3 and links no graphics or font library. The tests need fontconfig, a font, OpenSSH and `nc`. Install `base-devel rustup git python fontconfig ttf-dejavu openssh openbsd-netcat`. `rustup` then installs the toolchain from `rust-toolchain.toml`. Without a container runtime, build on the host using all available CPU cores and a single task-owned `CARGO_TARGET_DIR` in `/tmp` reused across all commands during the feature (leaving Cargo's default incremental compilation enabled while iterating, and deleting `CARGO_TARGET_DIR` only once the complete feature/task is done). The manual fixture needs `nc` from `openbsd-netcat` and Python 3.

Rune opens its libraries at run time: `libwayland-client.so.0`, `libxkbcommon.so.0` and `libvulkan.so.1` with a driver such as `vulkan-intel`. Without a usable Vulkan driver it draws on the CPU. The app also runs fontconfig's `fc-list` and `fc-match` to find the monospace and terminal fonts. IBM Plex Sans (the interface) and IBM Plex Mono (the monospace fallback) are [embedded](crates/vela-app/assets/fonts/README.md). `readelf -d` shows only libc, libm and libgcc.

Local delete (Delete) moves items to the freedesktop Trash: the home trash, or `.Trash-<uid>` on another disk mounted from a block device. Items on tmpfs such as `/tmp`, or on a disk whose trash cannot be prepared, are copied into the home trash, as Dolphin does, because Dolphin does not list trashes on memory disks.

Run the dev release binary in a Wayland session. `VELA_CONFIG_DIR` isolates the configuration and `VELA_DEV_LOG=1` prints the usual diagnostics. The window sets the `vela` app id for Hyprland rules. Files open with `xdg-open`, external terminals launch through their preset, and "Show in Folder" opens the parent folder.

On Linux, Cmd shortcuts are Ctrl, and the integrated terminal uses Ctrl+Shift+C, Ctrl+Shift+V and Ctrl+Shift+A so Ctrl+C, Ctrl+V and Ctrl+A reach the shell. The terminal font shortcuts are Ctrl+Shift+`+` (grow), Ctrl+Shift+`-` (shrink) and Ctrl+Shift+0 (reset to the imported font size or Vela default). Vela matches them by the character typed: `*` or `+`, `_`, and `=` on a Spanish QWERTY layout (`+` also covers the US `=` key). Steps are 1 pt from 6 to 48, applied to every open terminal. Ctrl+`-` and Ctrl+0 without Shift are not bound.

File copy/paste with Dolphin and other file managers requires Wayland `ext-data-control-v1` or `zwlr-data-control-v1`. Without data-control, only copies between Vela's panes work. Linux staging is in `$XDG_CACHE_HOME/vela/staging`, falling back to `~/.cache/vela/staging`.

Remote drag-out to Dolphin uses the standard Wayland data-device protocol (no data-control needed). The first drag stages files up to 2 GB. Wait for "Ready to drag" and repeat. Dropping inside Vela (any pane) discards a pending drag stage silently (no transfer-strip row, partial staging directory removed) and keeps a finished one cached. A selection over the limit stays silent at drag start and shows "Files over 2 GB can't be dragged to other apps…" only when the drag leaves the window. Ctrl/Cmd+C over the limit shows "Files over 2 GB can't be pasted into other apps…" immediately. The text depends on whether a paired remote pane can still paste it (a copy over the limit between Local and Remote cannot be pasted back into Vela). The drag offers Copy only, so Dolphin's menu has no Move, and the next drag re-stages missing paths. A staged selection starts as the native file drag itself, and the panes recognise their own staged copies coming back over them, so it still moves within a pane and copies to the other. Local Linux drag-out is disabled, because nobody has conclusively verified what a drop does with real originals, including with Shift. Do not enable it until that safety check is complete.

Files dragged from Dolphin or any file manager onto a remote pane (a folder row, or the pane for its folder) upload through the usual queue (`finder_drop`, via wl_data_offer `text/uri-list`). Vela asks for Copy only, so originals never move. On Hyprland these drops need [our Rune patch](docs/upstream/rune-hyprland-copy-drop.md), which the build applies. Local panes do not accept external drops. `valid_external_paths` / `external_drop_target` refuse Vela's own staged copies (anything inside the staging root, including `VELA_DEV_STAGING_ROOT`), with no highlight and no upload. One staged item makes them refuse the whole drop. The check canonicalizes paths on both sides and matches the prefix by component. It uses the raw path when a file is gone, and refuses nothing when the staging root is unknown.

We verified drops natively on Hyprland with Dolphin and a `zwlr_virtual_pointer_v1` client. A single file, a folder row (highlights), a nested folder, and a multi-selection with spaces, `#` and `ñ` uploaded with identical content, and the originals stayed. A staged copy dragged from Dolphin got no highlight and no upload. A Vela remote drag that leaves the window and returns is an internal drag again, so nothing is uploaded. X11 and other compositors are unverified.

For an exact-width layout capture on Hyprland, launch through a temporary wrapper script that sets the dev variables and ends with `exec /path/to/vela`, then run `hyprctl dispatch 'hl.dsp.exec_cmd("/tmp/vela-run/run.sh", { workspace = "3 silent", float = true, size = {736, 700} })'`. Check `hyprctl clients -j` reports class `vela`, `floating: true` and the requested size. Focus workspace 3 with `hl.dsp.focus({ workspace = "3" })` for `grim`, then workspace 1 and close with `hl.dsp.window.close({ window = "class:^vela$" })`. The exec rule works on Hyprland 0.57.2 even with workspaces 1 and 2 occupied. `VELA_DEV_WINDOW_FLOAT=1` alone does not make the window float.

## Windows (x86_64-pc-windows-msvc)

Build natively with the MSVC toolchain from `rust-toolchain.toml`, with a task-owned `CARGO_TARGET_DIR` under `%TEMP%`, and run the same `cargo fmt`, `clippy` (with and without `--features dev`) and `cargo test --workspace` commands. Run `pwsh -NoProfile -File scripts/test-installer.ps1` (or `powershell -NoProfile -ExecutionPolicy Bypass -File ...` on Windows PowerShell 5.1) for the installer. Vela uses `System32\OpenSSH\ssh.exe`, `ssh-keygen.exe`, `curl.exe` and `tar.exe` by absolute path, never Git Bash or MSYS2 copies.

There is no `ControlMaster`. The SFTP `ssh.exe` is the connection, each terminal opens its own, and the session's loopback-TCP askpass server answers a terminal's password prompt from its in-memory cache. `vela.exe` becomes the askpass helper when `VELA_ASKPASS_MODE` is set. The default agent is the `\\.\pipe\openssh-ssh-agent` named pipe.

Build remote paths with `vela_core::path::join_remote` and `with_file_name_remote`. Show them and send them to a shell with `remote_text`/`remote_str`, and pass them through `vela_core::path::remote` before SFTP. `Path::join` inserts `\` on Windows, so a path built with it would reach the remote shell as `/home\user`.

`crates/vela-app/build.rs` embeds `VELA_WINDOWS_ICON` or `packaging/icons/vela.ico` when present. `vela_app::run` passes that resource to Rune (`set_app_icon_resource`) for the title bar, taskbar and Alt+Tab. Without it they show the default icon even though Explorer shows Vela's. Release builds use the GUI subsystem, so stdout only exists when a parent such as `ssh.exe` passes handles.

Windows includes the MCP server, CLI, harness registration and Agents UI. IPC uses `\\.\pipe\vela-mcp-<sid>` with a protected user-only DACL and mutual process SID verification. Exec and exclusive rename start a separate `ssh.exe` with cached-only askpass, strict host checking and no forwarding. An empty or rejected cache fails without a prompt. Harness paths start at `%USERPROFILE%`, and binary discovery respects `PATHEXT`. Native Windows end-to-end verification remains pending. Linux cross-checks cannot verify named-pipe runtime behavior.

Files panes have a draggable split and metadata column widths, plus per-pane header sorting, and the dock under them (`dock.rs`: terminal tabs, the terminal in Both, and Activity) a draggable height. These preferences persist under `[files]` in settings.toml. See [Files layout and sorting](docs/FILES.md) for defaults, clamps and ordering.

The file menu has **Share…** on macOS only (`files::share::OFFERED`). `share_selection` in `finder.rs` stages remote files with `Purpose::Share` and keeps those copies until Vela quits. `macos::share` opens `NSSharingServicePicker` on the next turn of the main run loop, never inside a Rune handler. Tests record the call in `files::share::tests::OPENED` instead. The native menu has opened on a Mac with v0.2.5-rc.1; AirDrop, remote files and the copy-only restriction (`ShareDelegate`, from macOS 15) are unconfirmed there. See [Share](docs/FILES.md#share).

Dragging within a file pane moves items. Dragging into the opposite pane copies through the transfer queue. Ctrl/Cmd+X then Ctrl/Cmd+V moves within the same server connection or between local panes only. See [Cut and paste](docs/FILES.md#cut-and-paste).
