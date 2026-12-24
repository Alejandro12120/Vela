# Server list

The sidebar lists the saved servers in up to three groups. It hides a group without servers.

- **Open**: the servers that are connected, connecting or disconnecting, pinned or not.
- **Pinned**: the pinned servers that are not open.
- **Servers**: all the others.

Every group keeps the saved order. Connecting moves a server to Open and disconnecting returns it to its place. Neither changes `servers.toml`. While the pointer is over the list nothing moves by itself, so that a click never lands on another server. A server that opened or closed changes groups when the pointer leaves, or at once when you open a server from the keyboard. A connection that fails leaves Open and shows a red dot.

Selecting a server that isn't connected shows its **Connect** button beside your own files. See [Without a connection](FILES.md#without-a-connection).

## Rows

Settings → Interface → **Server List** chooses the rows and applies at once (`server_list` in `settings.toml`):

- **Detailed** (`"detailed"`, the default): the icon and the name, then the status dot and `user@host`. The pin button shows under the pointer and on the selected server.
- **Compact** (`"compact"`): the icon and the name on one line. `user@host` is in the tooltip and only a server that is open or failed to connect has a dot. Pin and unpin from the context menu or by dragging.

The end of a row shows the first of these that applies to its server: a failed transfer, the percentage of the running one, or edited files that are not uploaded yet. The tooltip says it in words. It also has the name and the address when they do not fit.

## Finding a server

**Find Server** shows only the servers whose name, user or host has every word typed. Typing never selects or connects.

- Return selects the first result, which is highlighted, and connects it if it is not open.
- Down goes to the results. Up and Down select the server they reach, and Up from the first one returns to the field.
- Esc empties the search.

Return or Space on a focused row does the same as a double click: it selects the server and connects it.

## Server header

The selected server has one row above its files and terminal, in this order: the sidebar button, the server's icon and name, `user@host`, the key exchange, its [MCP access](MCP.md), **Agents** when there is something to show, **Files | Both | Terminal** and **⋯**. The key exchange and the view switch are there only while it is connected. Click the name to open [Go to](#go-to).

In a narrow window the header stays on one row. It drops these in order, so that the name stays readable:

1. the word beside a **Classical** or **Unknown** key exchange, which leaves the lock with `!` or `?`. A post-quantum exchange shows only its lock at every width;
2. the labels of Files, Both and Terminal;
3. the label of **Agents**;
4. part of the address;
5. the label of **MCP**;
6. the rest of the address, which is then in the tooltip of the name;
7. the server's icon.

Only then does Vela cut the name. A control that loses its label keeps it in a tooltip.

## Key exchange

The lock in the header shows whether the connection negotiated a post-quantum key exchange. Those are the ML-KEM and sntrup761 hybrids, which OpenSSH 9.0 and later offer by default.

- A lock alone means post-quantum.
- **Classical** or **Unknown** beside the lock names the other two results. A narrow window shortens them to `!` and `?`.
- Clients older than OpenSSH 8.5 report Unknown.

Hover over the lock to see the key exchange, the host key, the cipher and, unless the cipher includes it, the MAC. Vela reads these from the connection's own `ssh`, so they describe the target host even through `ProxyJump`. It limits `LogVerbose` to the OpenSSH functions that report them, and neither stores other debug output nor shows it in error messages.

On Windows, the lock describes the file-transfer `ssh.exe`, because each terminal opens its own connection.

## Server menu

**⋯** in the header and a right click on a server in the sidebar open the same menu. The right click does not select the server, and the menu acts on the server it was opened on.

- **New Terminal** and **Open in ...** ([the external terminal](TERMINALS.md)), or **Connect** while the server is not connected. New Terminal and Connect go to that server's page.
- **MCP Access...**, also while MCP is off or its button is hidden from the header.
- **Pin** or **Unpin**, **Edit Server...** and **Duplicate...**.
- **Delete...**, which asks first.
- **Disconnect**, alone at the end. It does not ask. It closes the server's terminals, and its running transfers fail. They stay in [Activity](FILES.md#activity), where **Retry** sends what did not finish once the server is connected again.

Up, Down, Home and End move through the menu, Return chooses and Esc closes it and gives the focus back.

## Order

Drag a row within Pinned or Servers to move it, or across to pin or unpin it. Without a Pinned group, drop it on the top of the sidebar to pin it. Alt+Up and Alt+Down (Option on macOS) move the focused row one place within its group. Rows in Open and search results do not move.

## Go to

Ctrl+K (Cmd+K on macOS) opens one field for servers, files and actions. With a terminal focused on Linux and Windows it is Ctrl+Shift+K, because Ctrl+K cuts to the end of the line in the shell. Up and Down choose, Return goes there, and Esc, the same shortcut or a click outside closes it and gives the focus back.

- **Servers**: choosing an open one shows it, and choosing a closed one connects it. The same words as in **Find Server** find them. Open servers come first, then pinned ones. The connected server on screen is left out.
- **Listed Files**: the files and folders in the two panes of the selected server whose name holds every word. Return selects the file in its pane. Vela searches only folders you have opened and requests no new listings, on your disk or on the server. It looks at up to 20,000 items per pane and shows five.
- **Actions**: what can be done now, such as a new terminal, disconnecting, the MCP access of the server or Settings, with its shortcut. Each one does the same as its button, with the same confirmations.

It does not open over a dialog, Settings, a menu or an MCP request, and it never answers one. A question from SSH or about a transfer that comes up while it is open shows when it closes. An MCP request shows over it, without taking the keys.

## Signing in

The server form lists the keys of your Bitwarden SSH agent. Vela passes the chosen public key with `IdentitiesOnly=yes`, so extra keys do not use up the server's authentication attempts. With a password, Vela asks when you connect and never writes it to disk.

On macOS and Linux, Vela keeps one `ControlMaster` connection per server, so OpenSSH asks for a password, passphrase or agent approval once per session.

## First server

Without saved servers, the window lists the hosts of `~/.ssh/config`. **Connect** saves a host and connects to it, **Add All** saves them all, and **Add Server** opens the form.

- Vela lists the names in `Host` lines without wildcards, also from included files. It never writes to `~/.ssh`, never copies a key and never runs a command, so it leaves out hosts inside `Match` blocks.
- A server saved this way connects with its alias, so OpenSSH applies everything the configuration says about it, such as `HostName`, `User`, `Port`, `ProxyJump` and `IdentityFile`. Later changes to the configuration apply too. Vela turns off `RemoteCommand` and `RequestTTY` for the connection.
- `servers.toml` keeps the alias as the host and `kind = "ssh_config"` as the way to sign in. In the form, **SSH Config** is the third way to sign in for these servers. Choose another to stop using the configuration.
- Without saved servers, Vela reads the file at startup. It reads it again when you delete the last server, and never while there are servers.
