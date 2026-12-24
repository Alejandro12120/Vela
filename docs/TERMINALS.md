# Terminal settings

A server's page has three views: **Files**, **Both**, with the files above the terminal, and **Terminal**. A server opens in Files, and no shell starts until you choose Both, Terminal, the **+**, **Open Terminal Here** or **Run**. Each server keeps its view, its tabs and the selected tab while you use other servers, until it disconnects.

The tabs are in the strip at the bottom, in every view. Clicking one in Files opens Both, and so do **+**, **Open Terminal Here** and Run. **+** starts a shell in the current remote folder. Drag the strip's top edge to resize the terminal under the files, and double-click it to restore the default. The height is the same for every server and is saved as `dock_height` under `[files]` in settings.toml (`236` logical pixels, at least 96). The shell gets the new size when the edge stops moving, not during the drag.

A tab is named by the last folder of the shell's title or by the command in it, without `user@host`. The tooltip has the whole title. Without a title it is the folder or the file it started with. The active tab joins the terminal surface below it. Tabs that don't fit scroll sideways. Close a tab with the borderless × (shown on the active tab or on hover) or middle click. Closing the last tab returns to Files. A tab closes by itself when its shell exits cleanly. After a failed start or an unexpected exit it stays open with Restart. Running a file uses the active prompt, or opens a new tab when the active terminal is in an alternate screen.

**Open Terminal Here** in a remote pane's right-click menu opens a new tab already in that folder, switches to Terminal and focuses the tab. A folder row opens that folder, a file row its parent folder, and empty list space the pane's current folder. With several items selected, the right-clicked row decides. In the left pane showing another saved server, it selects that server and opens the tab in its session, as Run does. Local panes don't offer it, since terminal tabs are SSH sessions. A folder name with a newline, carriage return or NUL shows an error instead of opening the tab. Restart in that tab starts in the remote pane's current folder.

For tabs, macOS uses Cmd+T/Cmd+W and Cmd+Shift+]/[. Linux and Windows use Ctrl+Shift+T/Ctrl+Shift+W and Ctrl+PageDown/PageUp. Ctrl+Tab/Ctrl+Shift+Tab cycle on every platform. These shortcuts apply only in the terminal, except the one for a new tab. Files, Terminal and Both are Cmd+1, 2 and 3 on macOS and Ctrl+1, 2 and 3 elsewhere. In Both, F6 goes from the files to the terminal and Ctrl+F6 from the terminal to the files, because F6 alone reaches the shell. [Go to](SERVERS.md#go-to) is Cmd+K on macOS and Ctrl+Shift+K elsewhere, where Ctrl+K reaches the shell.

**External Terminal** in Settings > Terminal chooses the application used by **Open in ...** in the server's [menu](SERVERS.md#server-menu) and in Go to, and **Run in ...** in the remote file menu. Each invocation starts a separate SSH channel through the current connection. Open starts in the remote pane's directory, and if the application can't start, the reason shows in the terminal or, while that is out of view, under the files. Run executes the selected script and leaves an interactive shell open. If a remote path contains a newline, carriage return, or NUL, an ordinary terminal starts in the login directory and Run shows an error.

Automatic prefers Kitty and otherwise uses the first available preset in the order shown below for the platform. Vela looks for executables in its Linux `PATH` and app bundles in the standard macOS application directories. Unknown or unavailable saved IDs also use Automatic.

| Platform | Terminal | Setting ID | Launch |
| --- | --- | --- | --- |
| Linux | Kitty | `kitty` | `kitty --detach` opens a window. [Kitty CLI](https://sw.kovidgoyal.net/kitty/invocation/) |
| Linux | Ghostty | `ghostty` | `ghostty +new-tab -e` uses D-Bus when available (Ghostty 1.4+), with `ghostty -e` as the new-window fallback. [Ghostty 1.4 release notes](https://ghostty.org/docs/install/release-notes/1-4-0) |
| Linux | WezTerm | `wezterm` | `wezterm start --new-tab --no-auto-connect --domain local --` prefers a new tab in a running GUI, otherwise opens a window. [WezTerm release notes](https://wezterm.org/changelog.html) |
| Linux | Alacritty | `alacritty` | `alacritty -e` opens a window. [Alacritty CLI](https://alacritty.org/releases/0.16.1/cmd-alacritty.html) |
| Linux | foot | `foot` | `foot --` opens a Wayland window. [foot manual](https://man.archlinux.org/man/extra/foot/foot.1.en) |
| Linux | Konsole | `konsole` | `konsole --new-tab -e` opens a new tab or window. [Konsole handbook](https://docs.kde.org/stable_kf6/en/konsole/konsole/command-line-options.html) |
| Linux | GNOME Terminal | `gnome-terminal` | `gnome-terminal --tab --` opens a new tab or window. [GNOME Terminal help](https://help.gnome.org/gnome-terminal/pref-tab-window.html) |
| Linux | xterm | `xterm` | `xterm -e` opens an X11 window. [xterm manual](https://invisible-island.net/xterm/manpage/xterm.html) |
| macOS | Kitty | `kitty` | `open -na kitty --args` opens a new instance. [Kitty CLI](https://sw.kovidgoyal.net/kitty/invocation/) |
| macOS | Terminal | `terminal` | Launch Services opens a private `.command` file in Terminal. [Apple command file guide](https://developer.apple.com/library/archive/documentation/Porting/Conceptual/PortingUnix/unix_environments/unix_environments.html) |
| macOS | iTerm2 | `iterm2` | AppleScript creates a tab in the current window or opens a window. macOS may ask for Automation permission. [iTerm2 scripting reference](https://iterm2.com/documentation-scripting.html) |
| macOS | Ghostty | `ghostty` | `open -na Ghostty.app --args --window-save-state=never -e` opens a new instance. Ghostty 1.4 or later includes the macOS argv fix. [Ghostty 1.4 release notes](https://ghostty.org/docs/install/release-notes/1-4-0) |
| macOS | WezTerm | `wezterm` | The bundle's CLI uses the same `start` flags as on Linux. [WezTerm CLI](https://wezterm.org/config/launch.html) |
| macOS | Alacritty | `alacritty` | The bundle's executable accepts `-e` and opens a window. [Alacritty CLI](https://alacritty.org/releases/0.16.1/cmd-alacritty.html) |

Direct launches append `/usr/bin/ssh` and the SSH arguments. Terminal and iTerm2 receive only the path to the launcher. The launcher reads the arguments from a private file and passes them individually to SSH.

## Integrated terminal configuration

**Configuration Source** selects which configuration to read into Vela. Automatic tries the selected external terminal's config, then Kitty, then Vela defaults. Choose **None** to use defaults directly. **Reload** rereads the source and applies the supported values to all open integrated terminals. Saved Vela font size and copy-on-select preferences override imported values. **Colors > Imported** uses the imported palette while available. See [Terminal colors](#terminal-colors). Vela accepts the old `terminal_colors = "kitty"` setting as an alias for `"imported"`.

| Source | File discovery | Imported values |
| --- | --- | --- |
| Kitty | `KITTY_CONFIG_DIRECTORY/kitty.conf` or `$XDG_CONFIG_HOME/kitty/kitty.conf`, using `~/.config` as the default XDG directory | `font_family`, `bold_font`, `italic_font`, `bold_italic_font`, `font_size`, `foreground`, `background`, `cursor`, `cursor_text_color`, `selection_foreground`, `selection_background`, `color0` to `color15`, `cursor_shape`, `scrollback_lines`, `copy_on_select`, `macos_option_as_alt`, `include`, `globinclude`. [Kitty configuration](https://sw.kovidgoyal.net/kitty/conf/) |
| Ghostty | XDG `ghostty/config` and `ghostty/config.ghostty`, followed by the same files in `~/Library/Application Support/com.mitchellh.ghostty` on macOS | `font-family` and its three style variants, `font-size`, foreground, background, cursor and selection colors, `palette` indices 0 to 15, `cursor-style`, `copy-on-select`, `macos-option-as-alt`, and `config-file` (applied after the default files). Uses hex colors. [Ghostty configuration](https://ghostty.org/docs/config) |
| Alacritty | XDG `alacritty/alacritty.toml` or `alacritty.toml`, then `~/.config/alacritty/alacritty.toml`, `~/.alacritty.toml`, or `/etc/alacritty/alacritty.toml` | `font.*.family`, `font.size`, `colors.primary`, `colors.normal`, `colors.bright`, `colors.cursor`, `colors.selection`, `cursor.style`, `scrolling.history`, `selection.save_to_clipboard`, `window.option_as_alt`, and `general.import` (also reads legacy root-level `import`). Imports load in order before the file that includes them. [Alacritty configuration](https://alacritty.org/releases/0.16.1/config-alacritty.html) |
| foot | `foot/foot.ini` under XDG config home, then `XDG_CONFIG_DIRS` (default `/etc/xdg`) | First `font` family and its point `size`, style font families, `cursor.style`, `scrollback.lines`, `selection-target`, ANSI 0 to 15 and foreground/background/cursor/selection colors from the palette chosen by `initial-color-theme`, and in-place absolute or home-relative `include`. [foot configuration](https://man.archlinux.org/man/foot.ini.5.en) |
| WezTerm (partial) | `WEZTERM_CONFIG_FILE`, XDG `wezterm/wezterm.lua`, `~/.config/wezterm/wezterm.lua`, or `~/.wezterm.lua` | Simple `config.font_size`, `config.font = wezterm.font("Family")`, `config.scrollback_lines`, and `config.send_composed_key_when_*_alt_is_pressed` assignments. Vela reads these as text. Lua evaluation, modules, and WezTerm palettes are unsupported. [WezTerm configuration](https://wezterm.org/config/files.html) |

Vela skips missing includes and stops at includes that form a cycle. It does not import other terminal profiles, Ghostty named themes and colors, palette entries above ANSI 15, or foot font sizes in pixels.

### Terminal colors

With **Colors > Vela theme** (`terminal_colors = "theme"`, the default) the terminal follows the selected theme, and open terminals change with it and with light and dark. Vela uses the colors that the theme defines for the terminal as they are. It takes the others from the theme's background, text and accent, and from one of two sets of ANSI colors, chosen by whether the background is light or dark. An imported configuration still provides the font and the behavior, but none of these colors.

Programs also combine colors with their own backgrounds. When Vela's own ANSI colors or text would fall below a contrast of 4.5:1, Vela adjusts them while drawing to raise the contrast. It does not touch 256-color and true-color values, a theme's own ANSI colors or an imported palette.

With **Colors > Imported** (`terminal_colors = "imported"`) the palette is the imported one, with Kitty's defaults for what the configuration leaves out. While no palette is available Vela uses the theme and keeps the choice.
