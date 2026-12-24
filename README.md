<div align="center">

# Vela

A native SSH and SFTP client for macOS, Linux and Windows, written in Rust with [Rune](https://github.com/anomalyco/rune).

[![CI](https://github.com/Alejandro12120/Vela/actions/workflows/ci.yml/badge.svg)](https://github.com/Alejandro12120/Vela/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/Alejandro12120/Vela?label=release)](https://github.com/Alejandro12120/Vela/releases)
[![License: GPL-3.0](https://img.shields.io/badge/license-GPL--3.0--or--later-blue.svg)](LICENSE)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/files-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/files-light.png">
  <img alt="Vela dual-pane SFTP workspace" src="docs/screenshots/files-dark.png" width="100%">
</picture>

</div>

Vela puts a dual-pane SFTP file manager and an SSH terminal in one native binary. It runs your system `ssh` binary for connections. On Linux it uses about 70 MB of RAM at idle and opens in under 0.1 seconds, even on the first launch. With frosted glass on (it is off by default), the first launch takes about a second while the graphics driver compiles the shaders. See the [measurements](docs/RUNE_MIGRATION.md#final-measurements).

## What Vela does

- **Dual-pane SFTP browser.** The selected server is in the right pane. Each pane names its source beside its path. Click **Local** in the left one to browse another saved server and copy files between the two SFTP sessions through this machine. Each open server view remembers its left pane choice. Folders expand in place, as in Finder, and long lists are virtualized. Right-click either pane to create a New Folder or New Text File. Dragging inside a pane moves items, and dragging to the opposite pane copies them through a transfer queue.
- **Activity with Retry.** The strip at the bottom shows what is running or failed on any server, and **Activity** lists the transfers, the remote edits with **Upload Now** and **Stop Editing**, and what agents did. Retrying a failed or canceled transfer sends only what is missing and asks before it overwrites. See [Activity](docs/FILES.md#activity).
- **Server list with search.** The sidebar groups the servers into Open, Pinned and Servers, and its search finds them by name, user or host. Each row shows a running or failed transfer and edits that are not uploaded. Rows take two lines or one. A right click on a server and **⋯** in its header open the same menu: new terminal, external terminal, MCP access, pin, edit, duplicate, delete and disconnect. See [Server list](docs/SERVERS.md).
- **Go to.** `Ctrl+K` (`⌘K` on macOS) finds servers, files in the folders you have opened, and actions, from the keyboard. See [Go to](docs/SERVERS.md#go-to).
- **First server from `~/.ssh/config`.** Without saved servers, Vela lists the hosts of your SSH configuration to connect to them or add them all. These servers connect with their alias, so OpenSSH keeps applying that configuration. See [First server](docs/SERVERS.md#first-server).
- **System OpenSSH transport.** Vela reads `~/.ssh/config` and uses its `ProxyJump` and `known_hosts` settings. It keeps one `ControlMaster` connection per server, so OpenSSH asks for a password, passphrase, or agent approval once per session.
- **Post-quantum key exchange indicator.** The connected server's header shows whether the connection negotiated a post-quantum key exchange (ML-KEM or sntrup761 hybrids, which OpenSSH 9.0 and later offer by default). A lock alone means post-quantum. For the other two results, the header adds **Classical** or **Unknown** beside the lock, shortened to `!` or `?` in a narrow window. Hover over it to see the key exchange, host key, cipher and, unless the cipher includes it, MAC. Vela reads these from the connection's own `ssh`, so they describe the target host even through `ProxyJump`. It limits `LogVerbose` to the OpenSSH functions that report them, and neither stores other debug output nor shows it in error messages. Clients older than OpenSSH 8.5 report Unknown. On Windows, the indicator describes the file-transfer `ssh.exe`, because each terminal opens its own connection.
- **Bitwarden SSH agent and password auth.** The server form lists keys from your Bitwarden SSH agent and passes `IdentitiesOnly=yes` with the chosen public key, so extra keys do not exhaust authentication attempts. Password authentication prompts at connection time and never writes passwords to disk.
- **Remote editing with upload on save.** Double-clicking a remote text file downloads a working copy and opens it in your editor, such as VS Code, Cursor, Zed, Sublime Text, or the OS default. When you save, Vela checks the remote file for conflicts and overwrites it in place, so the remote inode, owner, and permissions stay the same.
- **Integrated SSH terminal.** Each connected server keeps its own SSH terminal tabs, built on `alacritty_terminal`. Show it under the files or on its own, with the tabs in the strip at the bottom. Use + to open a terminal in the remote pane's current directory. Right-click a remote folder or file and choose **Open Terminal Here** to open a new tab in that folder. Settings > Terminal lets you choose an external terminal, import font and color settings, and reload the configuration. **Open in ...** in the server's **⋯** menu opens the active SSH session in your chosen terminal, and **Run in ...** runs a remote script there. See [Terminal settings](docs/TERMINALS.md).
- **Desktop integration.** On macOS, you can drag files to and from Finder and copy or paste remote files with Finder. Deleting local files moves them to the macOS Trash, or to the freedesktop Trash on Linux.
- **Themes and translucency.** Vela has six built-in themes, separate light and dark theme choices, a live color editor with contrast checks, and optional frosted glass.

The file-pane path bar suggests directories as you type, for local and remote folders. Use Up and Down to highlight a suggestion, Tab or a click to accept and continue editing, and Enter to accept a highlighted directory and navigate. Without a highlight, Tab completes the common prefix and Enter opens the typed path. Esc closes suggestions. Hidden directories appear when you type a dot or enable hidden files.

<table>
  <tr>
    <td width="50%">
      <img alt="Integrated SSH terminal" src="docs/screenshots/terminal-dark.png">
      <p align="center"><sub>The integrated SSH terminal can use Vela theme colors or imported colors.</sub></p>
    </td>
    <td width="50%">
      <img alt="Settings and themes" src="docs/screenshots/settings-dark.png">
      <p align="center"><sub>Settings include built-in themes, separate light and dark picks, and frosted glass.</sub></p>
    </td>
  </tr>
</table>

## Install

### Quick install

On macOS and Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/Alejandro12120/Vela/main/install.sh | sh
```

On Windows, from PowerShell:

```powershell
irm https://raw.githubusercontent.com/Alejandro12120/Vela/main/install.ps1 | iex
```

The install script detects your OS and CPU architecture, downloads the matching archive from [GitHub Releases](https://github.com/Alejandro12120/Vela/releases), and checks both its Ed25519 signature and SHA-256 checksum before installing.

- **macOS.** On Apple Silicon, the script installs `Vela.app` into `/Applications` with its native app icon so Spotlight and the Dock find it.
- **Linux.** On x86_64 Wayland systems, the script installs the `vela` binary, its `.desktop` file, and its icon so Rofi, Fuzzel, Walker, and other launchers list it.
- **Windows.** On x86_64, `install.ps1` installs `vela.exe` into `%LOCALAPPDATA%\Programs\Vela`, adds a **Vela** Start menu shortcut, and adds the folder to your user `PATH`. It verifies the release with the system `ssh-keygen.exe` and needs no administrator rights. Set `VELA_INSTALL_DIR`, `VELA_NO_SHORTCUT=1` or `VELA_NO_MODIFY_PATH=1` to change this.

The installer defaults to the latest stable release. To include prereleases, append `sh -s -- --prerelease` to the command above, or set `VELA_PRERELEASE=1` in the shell that runs the installer. Finding prereleases requires Python 3. Use `--version <tag>` to install a specific release. On Windows, pass `-Prerelease` or `-Version <tag>` to the script, for example `& ([scriptblock]::Create((irm https://raw.githubusercontent.com/Alejandro12120/Vela/main/install.ps1))) -Prerelease`. You can also set `VELA_PRERELEASE=1` or `VELA_VERSION` before running `irm ... | iex`. The PowerShell installer needs no Python.

### Manual install

Download the archive for your system from [Releases](https://github.com/Alejandro12120/Vela/releases).

- **macOS.** Extract `Vela-<version>-macos-aarch64.tar.gz` and move `Vela.app` into `/Applications`.
- **Linux.** Extract `vela-<version>-linux-x86_64.tar.gz`, place `vela` in a directory on your `PATH` such as `~/.local/bin/vela`, and copy `vela.desktop` to `~/.local/share/applications/`.
- **Windows.** Extract `vela-<version>-windows-x86_64.zip` and place `vela.exe` in a folder such as `%LOCALAPPDATA%\Programs\Vela`. In-app updates replace `vela.exe` in that folder.

Every release includes detached `.sig` and `.sshsig` files, `SHA256SUMS.txt`, and a signed `manifest.json`. See [docs/RELEASES.md](docs/RELEASES.md) for manual verification commands.

## Updating

Click the check-for-updates button on the right side of the sidebar footer. When an update is available, hover over the button for the version and a short preview of the release notes. Click the button to review and confirm the update. Vela verifies the signed manifest and release archive, shows installation progress above the footer, and restarts automatically when the update finishes.

**Settings > Updates** shows the installed version. Turn on **Include Prereleases** to check for the highest published version, including release candidates. Vela checks again as soon as you change the setting. Turning it off while running a prerelease offers the latest stable version, even when that version is older.

You can also update by running the install script again or downloading a release by hand.

## Migrating from vSCP

Vela imports the legacy vSCP configuration on startup. It adds servers and trusted hosts, copies missing keys and themes, and fills default settings with legacy preferences. Existing Vela server entries, files, and customized preferences take precedence. The old built-in `vscp` theme becomes `vela`.

Vela also imports indexed remote-edit copies, including pending changes and conflicts. Close vSCP before migrating and reopen the working copies from Vela afterward. Vela keeps the legacy configuration directory if migration finds invalid settings or a conflicting working copy.

## Requirements

- **macOS.** Apple Silicon, macOS 14 or newer, and system OpenSSH.
- **Linux.** An x86_64 machine running a Wayland compositor, `libwayland-client`, `libxkbcommon`, fontconfig, system OpenSSH, and `xdg-open`. A Vulkan driver such as `vulkan-intel` or `vulkan-radeon` is recommended. Without one, Vela draws on the CPU. The interface font is built in.
- **Windows.** Windows 10 or 11 on x86_64, the built-in OpenSSH Client (`C:\Windows\System32\OpenSSH\ssh.exe`, an optional Windows feature that is installed by default on current releases), and preferably a GPU with a DirectX 12 driver. Without one, Vela draws on the CPU. Vela uses the system `ssh.exe`, `curl.exe` and `tar.exe`, and needs neither Git Bash nor MSYS2.

On Windows, Win32-OpenSSH has no dependable connection multiplexing, so the integrated terminal and MCP commands open their own SSH connections. Vela answers their password prompts with the password it keeps in memory, so you type it once per session. Background MCP operations use the same cached password and fail without prompting when the cache is empty or the server rejects it.

The SSH agent on Windows defaults to the `\\.\pipe\openssh-ssh-agent` pipe served by the OpenSSH Authentication Agent service or Bitwarden Desktop. Deleted local items go to the Recycle Bin. Copying, pasting and dragging files to or from Explorer is not available yet. Copying between Vela's panes works.

On Wayland, file copy/paste works with Dolphin and other file managers when the compositor supports `ext-data-control-v1` or `zwlr-data-control-v1` (such as Hyprland and KWin). On other compositors, copy/paste works only between Vela's panes.

You can also drag remote files and folders to Dolphin through the standard Wayland data-device protocol, which needs no data-control support. The first drag prepares a local copy of up to 2 GB. Wait for "Ready to drag" and drag again. Dropping inside Vela cancels that preparation, because the other pane copies straight from the server with no size limit. For a selection over 2 GB, Vela shows a notice when the drag leaves the window, and Ctrl/Cmd+C shows the same limit immediately. The drag offers Copy only, and the other app receives Vela's temporary copy, never the remote file itself. Dragging local files out of Vela is disabled on Linux until we verify what Dolphin does to original files when you drop them with modifier keys.

To upload, drag files and folders from Dolphin or another file manager onto a remote pane. Drop them on a folder row, which highlights, to upload into that folder, or on the rest of the pane to upload into its folder. Vela accepts only Copy there, so the originals never move. Vela refuses a drop when any item is one of its own temporary copies from a drag out, so it never uploads them back to the server.

## MCP

The MCP server runs on Linux, macOS and Windows. Windows uses a same-user named pipe at `\\.\pipe\vela-mcp-<sid>`, and each peer verifies the other's SID. Native Windows end-to-end verification remains pending.

Open **Settings > MCP** to register Vela with supported clients and manage permission profiles. Use **MCP Access...** in a server's **⋯** or right-click menu to choose its availability and rules. The global switch starts off, and so does access to each new server. While MCP is enabled, the **Agents** control shows live activity, pending approvals, temporary approvals and available rollbacks. Settings changes apply to the open app.

Run `vela mcp` as a stdio MCP server for Vela's SSH and SFTP tools. The CLI also supports `vela mcp status`, `vela mcp install --all` and `vela mcp uninstall --harness <id>`. In builds with the `dev` feature, use temporary directories for `VELA_CONFIG_DIR` and `VELA_MCP_HARNESS_HOME`, then set `VELA_DEV_SETTINGS=mcp` to open that section or `VELA_DEV_MCP_VIEW=harnesses|server:<display name>` to open a dialog at startup. `VELA_DEV_MCP_DIFF=<harness-id>` previews a pending dry-run diff in the installer. See the [MCP setup and integration guide](docs/MCP.md).

Hover over the operation in an MCP approval to read the full paths or command. To preview a transfer with long paths in a `dev` build, save a sample server in the temporary configuration and launch with `VELA_DEV_MCP_LIVE=upload`.

## Keyboard shortcuts

<details>
<summary>Show default shortcuts</summary>

| Action | macOS | Linux / Windows |
| --- | --- | --- |
| Switch to Files, Terminal or Both | `⌘1`, `⌘2`, `⌘3` | `Ctrl+1`, `Ctrl+2`, `Ctrl+3` |
| Go between the files and the terminal in Both | `F6`, `Ctrl+F6` in the terminal | `F6`, `Ctrl+F6` in the terminal |
| Toggle server sidebar | `⌘S` | `Ctrl+S` |
| Open Settings | `⌘,` | `Ctrl+,` |
| Go to a server, a file or an action | `⌘K` | `Ctrl+K`, or `Ctrl+Shift+K` in a terminal |
| Move the focused server in the list | `⌥↑`, `⌥↓` | `Alt+↑`, `Alt+↓` |
| Refresh active pane | `⌘R` | `Ctrl+R` |
| Toggle hidden files | `⌘⇧.` | `Ctrl+Shift+.` |
| Back, forward, and parent folder | `⌘[`, `⌘]`, `⌘↑` | `Ctrl+[`, `Ctrl+]`, `Ctrl+↑` |
| Open selected folder | `⌘↓` | `Ctrl+↓` |
| Copy across panes | `F5` | `F5` |
| Cut, then paste to move within the same server or computer | `⌘X`, then `⌘V` | `Ctrl+X`, then `Ctrl+V` |
| Copy and paste between paired servers | `F4`, then `⌘V` in the other pane | `F4`, then `Ctrl+V` in the other pane |
| Open the source selector from the left pane | `⌥L` | `Alt+L` |
| Rename selected item | `Enter` | `Enter` |
| Delete selected item | `⌘⌫` | `Delete` |
| New / close terminal tab | `⌘T`, `⌘W` | `Ctrl+Shift+T`, `Ctrl+Shift+W` |
| Next / previous terminal tab | `Ctrl+Tab`, `Ctrl+Shift+Tab` or `⌘⇧]`, `⌘⇧[` | `Ctrl+Tab`, `Ctrl+Shift+Tab` or `Ctrl+PageDown`, `Ctrl+PageUp` |
| Terminal copy, paste, and select all | `⌘C`, `⌘V`, `⌘A` | `Ctrl+Shift+C`, `Ctrl+Shift+V`, `Ctrl+Shift+A` |
| Terminal font size grow, shrink, and reset | `⌘+`, `⌘-`, `⌘0` | `Ctrl+Shift++`, `Ctrl+Shift+-`, `Ctrl+Shift+0` |

</details>

## Build from source

Building from source requires Rust `1.99.1`, pinned in [`rust-toolchain.toml`](rust-toolchain.toml), a C toolchain, Git and Python 3. `scripts/rune-source.py` downloads the pinned Rune source (about 310 MB, into `.rune/`) and applies [our patch](docs/upstream/rune-hyprland-copy-drop.md). Run it once before the first build, and again when the build asks for it.

<details>
<summary>Show Linux packages and build commands</summary>

On Arch Linux:

```sh
sudo pacman -S --needed base-devel git python wayland libxkbcommon \
  vulkan-icd-loader fontconfig openssh
```

On Ubuntu or Debian:

```sh
sudo apt-get install -y build-essential git python3 libwayland-client0 libxkbcommon0 \
  libvulkan1 mesa-vulkan-drivers fontconfig openssh-client openssh-server
```

Build and run the release binary:

```sh
python3 scripts/rune-source.py
cargo build --release
./target/release/vela
```

</details>

## License

Vela is licensed under the [GNU General Public License v3.0 or later](LICENSE). The Linux build embeds [IBM Plex](https://github.com/IBM/plex) under the [SIL Open Font License 1.1](crates/vela-app/assets/fonts/LICENSE). Every build includes [Inter](https://github.com/rsms/inter), through Rune, under the [same license](packaging/licenses/Inter.txt), and [Lucide](https://lucide.dev) icons under the [ISC License](crates/vela-app/assets/icons/LICENSE).
