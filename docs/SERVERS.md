# Server list

The sidebar lists the saved servers in up to three groups. A group without servers is not shown.

- **Open**: the servers that are connected, connecting or disconnecting, pinned or not.
- **Pinned**: the pinned servers that are not open.
- **Servers**: all the others.

Every group keeps the saved order. Connecting moves a server to Open and disconnecting returns it to its place; neither changes `servers.toml`. While the pointer is over the list nothing moves by itself, so that a click never lands on another server: what opened or closed changes groups when the pointer leaves, or at once when you open a server from the keyboard. A connection that fails leaves Open and shows a red dot.

## Rows

Settings → Interface → **Server List** chooses the rows and applies at once (`server_list` in `settings.toml`):

- **Detailed** (`"detailed"`, the default): the icon and the name, then the status dot and `user@host`. The pin button shows under the pointer and on the selected server.
- **Compact** (`"compact"`): the icon and the name on one line. `user@host` is in the tooltip and only a server that is open or failed to connect has a dot. Pin and unpin from the context menu or by dragging.

At its end a row shows the most pressing thing that happens on its server: a failed transfer, the percentage of the running one, or edited files that are not uploaded yet. The tooltip says it in words. It also has the name and the address when they do not fit.

## Finding a server

**Find Server** leaves the servers whose name, user or host has every word typed. Typing never selects or connects.

- Return selects the first result, which is highlighted, and connects it if it is not open.
- Down goes to the results. Up and Down select the server they reach, and Up from the first one returns to the field.
- Esc empties the search.

Return or Space on a focused row does the same as a double click: it selects the server and connects it.

## Order

Drag a row within Pinned or Servers to move it, or across to pin or unpin it. Without a Pinned group, drop it on the top of the sidebar to pin it. Alt+Up and Alt+Down (Option on macOS) move the focused row one place within its group. Rows in Open and search results do not move.
