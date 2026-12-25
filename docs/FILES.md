# Files view layout and sorting

Drag the divider between file panes to resize them. Double-click it to restore an equal split. Each pane keeps at least 200 logical pixels when the window has room. Smaller workspaces divide evenly. Vela keeps the saved ratio while the window is too narrow for it.

Click Name, Size, Modified, Permissions or Owner to sort a pane. Clicking its active header reverses the order, and the chevron shows the direction. Directories, including resolved directory symlinks, always precede files. Metadata ties use natural, case-insensitive names, then exact filesystem names. Missing metadata precedes known values in ascending order and follows them in descending order. Permissions compares the permission and special bits, not the file-type bits. Owner compares the owner, then the group. Numeric-only ids come first, by id, then names in natural order. An item with neither an owner nor a group counts as missing metadata.

Drag the left edge of a metadata header to resize its column. Dragging left widens it, and dragging right narrows it. Double-click that handle to reset the column. Name fills the remaining space. Owner, Permissions, Modified and Size hide in that order as space runs out, preserving their saved widths. Name reserves 120 pixels of filename space plus its icon/indent area. Deeply nested names still truncate normally. During a column drag, visible columns stay fixed and growth stops when Name reaches its reserved space. Releasing without a width change does not save preferences.

`settings.toml` stores these preferences in three tables:

- `[files]` has `split_ratio` (default `0.5`, limited to 0.15 to 0.85) and `dock_height`, the height of the terminal or Activity under the files.
- `[files.left]` and `[files.right]` each have a `sort` table and a `widths` table.
  - `sort` has `column` (`"name"`, the default, `"size"`, `"modified"`, `"permissions"` or `"owner"`) and `descending` (default `false`).
  - `widths` has the column widths in logical pixels, shown below.

| Column | Default | Allowed range |
| --- | ---: | --- |
| `size` | 65 | 48 to 240 |
| `modified` | 122 | 80 to 300 |
| `permissions` | 79 | 72 to 240 |
| `owner` | 128 | 64 to 240 |

Vela uses the default for a non-finite value and for a missing table or key.

Preferences belong to the left/right positions across server views. Changes save after a header click, handle double-click or pointer release. Sorting cached roots and subdirectories does not contact the server. Incoming listings use the current sort, including when a request completes after a header click. Sorting compares raw metadata and prepared name keys in place. The sort is unstable, but the name ties make its result deterministic.

## Source, copy button and toolbar

Each pane names its source beside its path, with its icon. Click the left one, or press Alt+L, to show this computer or another saved server there. The right pane is always the server selected in the sidebar. Its menu lists the other servers with an open connection, and choosing one selects it. With no other open server it is only a label.

### Without a connection

A server that isn't connected keeps your files on the left. Its name is on the right, with **Connect**, the progress with **Cancel**, or the error with **Retry**. Connecting, disconnecting and losing the connection do not change the left pane's folder, selection, scroll, filter or any name being typed. If the keyboard focus was in that pane it stays there, and Tab goes from its list to the button on the right.

All the servers that aren't connected show the same left pane. It starts in the folder of the page you came from. The server on screen takes it when it connects, and from then on the server has a left pane of its own. One that connects in the background starts its own and leaves this one alone. Without a connection its source menu lists this computer and the open servers, and never connects to one. If the server it shows closes, it goes back to this computer.

Opening, renaming, new folders, Trash, the clipboard and moving inside the pane work as usual. You can't copy to the other side, so the **Copy to** button and item are hidden and `F5` does nothing.

While a pane has a selection, its footer offers **Copy to <name>** (`F5`), named after the other pane's source and with an arrow toward it. It uses the same transfer queue and conflict dialog as other copies. Vela hides it while the other pane has no folder to copy into. The key applies to the active pane, so only its button shows it. The footer also counts the items, or the selection.

A narrow pane leaves buttons out: Forward and Show Hidden Files under 420 pixels, and Refresh under 300. They stay in the context menu with their shortcuts, as New Folder does. The source keeps only its icon under 240 pixels.

## Path bar

The path bar of a pane suggests folders as you type, local or remote. Hidden folders appear when you type a dot or show hidden files.

- Up and Down highlight a suggestion.
- Tab or a click accepts it, and you can keep typing. Without a highlight, Tab completes the part that all suggestions share.
- Enter opens the highlighted folder, or the typed path without a highlight.
- Esc closes the suggestions.

## Filter by typing

Type over a file list to show only the names that contain the text, in any case. "Find:" shows the text under the list, the footer counts the matches and each match is highlighted. Backspace removes the last letter. Escape, the × button and opening another folder clear it. Escape clears the filter first and a cut after that. Letters that need an input method or a dead key work too. Space and Delete keep their usual actions in a list, so the text cannot contain spaces. Shortcuts with Ctrl, Cmd or Alt keep working.

The filter covers what is already loaded and never asks the server for a listing. A match inside a folder you opened before shows under its parent folders, which are dimmed when their own names do not match. Opening a folder by hand shows everything in it until the text changes. Hidden files count only while they are shown.

Only what the filter shows can be selected. An item it hides leaves the selection, so Copy, Cut, Move, Delete and Permissions never reach something out of sight, and Select All, ranges and the selection box skip the dimmed folders. Clearing the filter keeps the selection made with it. When nothing is selected, Vela selects the first match.

## Owner column

Remote panes show an Owner column as `owner:group`. Local panes do not have it. OpenSSH servers name the owner and group in the `ls -l` style "longname" of each directory listing entry, and Vela reads the names from it. When the longname gives numeric ids, has another layout, or its size disagrees with the entry's attributes, the column shows the numeric `uid:gid` from the SFTP attributes instead, with `?` for a missing half and "—" when both are missing. Single-item lookups (stat) carry ids only, so names come from listings.

## Selection

Click a row to select it. Shift+click selects a range, and Ctrl+click (Cmd+click on macOS) toggles an item. Shift+Up/Down extends the range and Ctrl/Cmd+A selects all entries, or all matches while a filter is on.

Drag in blank list space, including metadata and the space beside a name on unselected rows, to draw a selection box. Movement under 4 pixels remains a click. A click below the rows clears selection. The box selects intersecting rows, including rows reached by scrolling. Hold Shift to add to the selection at mouse-down, or Ctrl/Cmd to toggle against it. The list scrolls while the pointer stays near its top or bottom edge. Escape cancels the box and restores the original selection. Disclosure-arrow clicks only expand or collapse folders and never start a selection box. If the list misses a mouse release, the next pointer movement without the left button held ends the box.

Drag the icon or name to move selected files into a folder in the same pane, or copy them to the opposite pane through the transfer queue. On a selected row, the whole row drags the selection, including the gap after the name and the metadata columns. To start a selection box, use an unselected row or the space below the rows. Short names have a minimum 64 pixel drag area. Dragging a remote selection to another app still stages a local copy first.

### Dropping files from other apps

Drag files or folders from Finder, Dolphin or another file manager onto a remote pane to upload them. Dropping on a folder row (which highlights) uploads into that folder. Dropping anywhere else in the pane uploads into the pane's current folder. Uploads go through the normal transfer queue, with the usual conflict dialog. On Linux (Wayland) and macOS the originals stay where they are, because Vela accepts only the Copy action. Local panes do not accept drops from other apps. Windows does not accept them yet, and X11 sessions are untested.

Vela keeps the temporary copies of remote files for a drag out in its staging folder (`$XDG_CACHE_HOME/vela/staging`, `~/Library/Caches/Vela/staging`). It refuses a drop that includes any file from there, so dragging a staged copy back in cannot send it to the server. The pane shows no highlight and uploads nothing, even when the selection also has other files. The check compares real paths, so symlinks and `..` do not get around it.

## Share

On macOS, right-click a selection and choose **Share…** to open the system's share menu, with AirDrop, Mail, Messages and your share extensions. It works in local and remote panes, with files and folders. Linux and Windows do not show the item.

Local files open the menu at once. Vela first copies remote files to its staging folder. Activity shows "Preparing to share…" with its progress and **Cancel**, and the menu opens when the copies are ready. The limit is 2 GB, as for a drag to another app. Over it, copy the files to this computer and share them from there. A newer share replaces one that is still being prepared. Disconnecting stops it. The clipboard, a cut and a pending drag stay as they were.

The staged copies stay until Vela quits, because AirDrop and Mail read them after the menu closes. Quitting while one is still sending can interrupt it. A shared copy cannot be dropped back into Vela.

From macOS 15, Vela asks macOS only to send a copy, not to collaborate through iCloud. On macOS 13 and 14, choose "Send Copy" in the menu yourself.

The menu has opened on a Mac with v0.2.5-rc.1. AirDrop and remote files are still unconfirmed there. Linux tests cover the item, the staging and the position of the menu.

## Cut and paste

Ctrl+X (Cmd+X on macOS) in a file list marks the selected items as cut. Their icons fade and their names turn secondary wherever they are visible, including other panes and views of the same server. Paste (Ctrl/Cmd+V) then moves them into the folder a regular paste would use: the selected folder under the cursor, or else the pane's folder. The move uses the same rename, conflict dialog and open-edit check as dragging within a pane, and refreshes the panes that show either folder.

A cut moves only within one filesystem: the same server connection, in any pane or view that shows it, or this computer's local panes. Pasting on another server or across Local and Remote leaves the files untouched, keeps the cut and shows "Cut files can only be moved within the same server" (or "within this computer"). Use Copy for those. Pasting into the folder that already holds the items clears the cut without moving anything. Vela refuses to paste a folder into itself or one of its folders and shows a notice, as it does for a drag.

Cut puts the paths on the system clipboard as plain text only, so other apps never receive the files and cannot move or delete them. A later Copy in Vela (Ctrl/Cmd+C or F4) or any copy in another app clears the cut, and paste then uses the copy. Escape in a file list, disconnecting the server, or a refresh showing that the items are gone also clears it. Ctrl/Cmd+X in the path bar or a rename field still cuts text.

## Permissions

Right-click a selection in a remote pane and choose **Permissions…** to change its mode. Local panes do not offer it. The item is disabled when the selection holds only symbolic links. Vela changes modes over SFTP, so every remote session supports it, including sessions opened over a caller-provided stream.

The dialog shows the item name, or "<n> items" for a multi-selection, and a grid of Read, Write and Execute for Owner, Group and Others. The octal field (`755`, or four digits such as `2775`) and the checkboxes stay in sync. Anything other than 3 or 4 digits from 0 to 7 shows an inline error and disables Apply. A symbolic preview such as `rwxr-xr-x` uses `s`/`S` for setuid and setgid and `t`/`T` for sticky, lowercase when the execute bit beneath is set. Owner and group are read-only, because changing ownership needs root. They show the name and id, such as "alejandro (1000)", when the listing named them, and otherwise the numeric id. A selection with different owners or groups shows "Mixed".

In a multi-selection each bit is set, clear or mixed. A mixed checkbox shows a dash and the octal field stays empty with the placeholder "Mixed". Clicking a mixed bit sets it, again clears it, and a third click returns it to mixed. Apply changes only the bits the user changed: for each item, `new = (old & !changed) | (chosen & changed)`, so every untouched bit keeps that item's own value. A bit clicked back to its initial value counts as unchanged. Typing a valid octal value makes every bit explicit, including the special bits, which a 3-digit value clears. Apply stays disabled until something changes.

**Advanced** holds setuid, setgid and the sticky bit, each with a short explanation and a caution about setuid and setgid on programs. It opens by itself when a selected item already has a special bit.

When the selection contains a folder, **Apply to** chooses how far the change reaches:

- **Selected items only** (default).
- **Selected items and everything inside**.
- **Files inside only**: files inside the selected folders change. The selected folders and the folders inside keep their mode.
- **Folders inside only**: folders inside the selected folders change. The selected folders themselves and the files inside keep their mode.

Selected files always change. Recursion uses the same changed-bits rule, so clearing Others → Write recursively never removes Execute from folders. Folders change after their contents, so removing read or execute from folders does not stop the walk. If Vela cannot list a folder that the change applies to, it changes that folder first and then lists it again.

Vela never changes or follows symbolic links, since SFTP SETSTAT changes a link's target. It skips selected links and links found inside. The footer counts selected links, and a notice reports how many Vela skipped in total.

Apply runs on the session's worker. During a long run the button counts the items examined, and Cancel (or Esc) stops between items. Failures, such as "Operation not permitted" on items owned by someone else, do not stop the run. They appear afterwards in the banner below the panes with one `path · error` line per item (the first 20, then "…and N more"). A short notice reports a stopped run and skipped links. Affected listings refresh, so the Permissions column shows the new modes. Esc or a click on the backdrop closes the dialog without applying. Enter applies when Apply is available. The dialog has no keyboard shortcut.

## Remote editing

Double-clicking a remote text file downloads a working copy and opens it in the editor chosen in **Settings > Editor**, or in the system's default. When you save, Vela checks the remote file for conflicts and overwrites it in place, so its inode, owner and permissions stay the same. **Activity** lists the open edits, with **Upload Now** and **Stop Editing**.

## Activity

The strip at the bottom of a server's page, connected or not, shows the first of these that exists: a transfer waiting for an answer, a failed one with its reason and **Retry**, a running one, then remote edits. It covers every server, so each entry names its route, such as `This computer → web-1`. **Activity** opens the whole list of transfers, remote edits and what the agents did. Its badge counts transfers waiting or failed, edits in conflict or not uploaded, and pending agent approvals.

Transfers stay in Activity after their server disconnects, until **Clear** or until Vela quits. Vela keeps the last 50 that finished without errors and removes older ones. Failed ones stay.

### Retry

**Retry** repeats a failed or canceled transfer with its original source and destination:

- Vela sends only what did not finish. If one item of several failed, it leaves the others alone.
- It asks again about existing destinations and does not reuse an earlier "apply to all" answer.
- It asks separately about a file that the earlier attempt may have left half-written, and says so, even after you apply Skip or Rename to all.
- It removes partial files of the earlier attempt before the retry writes.
- It needs a live session with the same host, port and user. Without one the row says which server to connect, and offers no Retry. A copy between two servers needs both.

Moves inside a server or between local folders are not transfers, so they have no Retry.
