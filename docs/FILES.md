# Files view layout and sorting

Drag the divider between file panes to resize them. Double-click it to restore an equal split. Each pane keeps at least 200 logical pixels when the window has room; smaller workspaces divide evenly. The saved ratio is retained when the window temporarily narrows.

Click Name, Size, Modified, Permissions or Owner to sort a pane. Clicking its active header reverses the order; the chevron shows the direction. Directories, including resolved directory symlinks, always precede files. Metadata ties use natural, case-insensitive names, then exact filesystem names. Missing metadata precedes known values in ascending order and follows them in descending order. Permissions compare permission/special bits, excluding the file-type bits. Owner compares the owner, then the group: numeric-only ids first, by id, then names in natural order; an item with neither an owner nor a group counts as missing metadata.

Drag the left edge of a metadata header to resize its column: dragging left widens it, and dragging right narrows it. Double-click that handle to reset the column. Name fills the remaining space. Owner, Permissions, Modified and Size hide in that order as space runs out, preserving their saved widths. Name reserves 120 pixels of filename space plus its icon/indent area. Deeply nested names still truncate normally. During a column drag, visible columns stay fixed and growth stops when Name reaches its reserved space. A release without a width change does not save preferences.

`settings.toml` stores these preferences under `[files]` (`split_ratio`, default `0.5`, and `dock_height`, the height of the terminal or Activity under the files), `[files.left]` and `[files.right]`. Each pane has a `sort` table (`column`, default `"name"`; also `"size"`, `"modified"`, `"permissions"` and `"owner"`; `descending`, default `false`) and a `widths` table (`size = 65`, `modified = 122`, `permissions = 79`, `owner = 128`). Widths use logical pixels. Allowed ranges are 48–240, 80–300, 72–240 and 64–240 respectively; the saved split ratio is limited to 0.15–0.85. Non-finite values fall back to defaults. Existing settings without these tables or keys retain defaults.

Preferences belong to the left/right positions across server views. Changes save after a header click, handle double-click or pointer release. Sorting cached roots and subdirectories does not contact the server. Incoming listings use the current sort, including when a request completes after a header click. Sort comparisons use raw metadata and prepared name keys, with in-place unstable sorting and deterministic name ties.

## Source, copy button and toolbar

Each pane names its source beside its path, with its icon. Click the left one, or press Alt+L, to show this computer or another saved server there. The right pane is always the server selected in the sidebar: its menu lists the other servers with an open connection, and choosing one selects it. With no other open server it is only a label.

### Without a connection

A server that isn't connected keeps your files on the left. Its name and what can be done about it are on the right: **Connect**, the progress with **Cancel**, or the error with **Retry**. Connecting, disconnecting and losing the connection leave the left pane as it is: its folder, selection, scroll, filter and any name being typed. If the keyboard focus was in that pane it stays there, and Tab goes from its list to the button on the right.

All the servers that aren't connected show the same left pane. It starts in the folder of the page you came from. The server on screen takes it when it connects, and from then on the server has a left pane of its own; one that connects in the background starts its own and leaves this one alone. Without a connection its source menu lists this computer and the open servers, and never connects to one. If the server it shows closes, it goes back to this computer.

Opening, renaming, new folders, Trash, the clipboard and moving inside the pane work as usual. There is no copy to the other side: the **Copy to** button and item are not there and `F5` does nothing.

While a pane has a selection, its footer offers **Copy to <name>** (`F5`), named after the other pane's source and with an arrow toward it. It runs the usual transfer queue and conflict dialog, and is not there while the other pane has no folder to copy into. The key applies to the active pane, so only its button shows it. The footer also counts the items, or the selection.

A narrow pane leaves buttons out: Forward and Show Hidden Files under 420 pixels, and Refresh under 300. They stay in the context menu with their shortcuts, as New Folder does. The source keeps only its icon under 240 pixels.

## Filter by typing

Type over a file list to show only the names that contain the text, in any case. "Find:" shows the text under the list, the footer counts the matches and each match is highlighted. Backspace removes the last letter. Escape, the × button and opening another folder clear it. Escape clears the filter first and a cut after that. Letters that need an input method or a dead key work too. Space and Delete keep what they do in a list, so a space cannot start or join the text, and shortcuts with Ctrl, Cmd or Alt stay shortcuts.

The filter covers what is already loaded and never asks the server for a listing. A match inside a folder that was opened before shows under its folders, which are dimmed when their own name does not match. Opening a folder by hand shows everything in it until the text changes. Hidden files count only while they are shown.

Only what the filter shows can be selected. An item it hides leaves the selection, so Copy, Cut, Move, Delete and Permissions never reach something out of sight, and Select All, ranges and the selection box skip the dimmed folders. Clearing the filter keeps the selection made with it. With nothing selected, the first match is.

## Owner column

Remote panes show an Owner column as `owner:group`; local panes do not have it. OpenSSH servers name the owner and group in the `ls -l` style "longname" of each directory listing entry, and Vela reads the names from it. When the longname gives numeric ids, has another layout, or its size disagrees with the entry's attributes, the column shows the numeric `uid:gid` from the SFTP attributes instead, with `?` for a missing half and "—" when both are missing. Single-item lookups (stat) carry ids only, so names come from listings.

## Selection

Click a row to select it. Shift+click selects a range; Ctrl+click (Cmd+click on macOS) toggles an item. Shift+Up/Down extends the range and Ctrl/Cmd+A selects all entries, or all matches while a filter is on.

Drag in blank list space, including metadata and the space beside a name on unselected rows, to draw a selection box. Movement under 4 pixels remains a click. A click below the rows clears selection. The box selects intersecting rows, including rows reached by scrolling. Hold Shift to add to the selection at mouse-down, or Ctrl/Cmd to toggle against it. The list scrolls while the pointer stays near its top or bottom edge. Escape cancels the box and restores the original selection. Disclosure-arrow clicks only expand or collapse folders and never start a selection box. If the list misses a mouse release, the next pointer movement without the left button held ends the box.

Drag the icon or name to move selected files into a folder in the same pane, or copy them to the opposite pane through the transfer queue. On a selected row, the whole row drags the selection, including the gap after the name and the metadata columns; start a selection box from an unselected row or the space below the rows. Short names have a minimum 64 pixel drag area. Remote selections retain the usual external drag staging behavior.

### Dropping files from other apps

Drag files or folders from Finder, Dolphin or another file manager onto a remote pane to upload them. Dropping on a folder row (which highlights) uploads into that folder; dropping anywhere else in the pane uploads into the pane's current folder. Uploads go through the normal transfer queue, with the usual conflict dialog. On Linux (Wayland) and macOS this copies: the originals stay where they are, because Vela accepts only the Copy action there. Local panes do not accept drops from other apps. Windows does not accept them yet, and X11 sessions are untested.

Vela refuses a drop that includes any file inside its own drag staging folder (`$XDG_CACHE_HOME/vela/staging`, `~/Library/Caches/Vela/staging`), where the temporary copies of remote files prepared for a drag out live. The pane shows no highlight and nothing is uploaded, so dragging a staged copy back in cannot send it to the server. The check covers every dropped item, so a selection that mixes staged copies with other files is refused whole. The check compares real paths, so symlinks and `..` do not get around it.

## Cut and paste

Ctrl+X (Cmd+X on macOS) in a file list marks the selected items as cut. Their icons fade and their names turn secondary wherever they are visible, including other panes and views of the same server. Paste (Ctrl/Cmd+V) then moves them into the folder a regular paste would use: the selected folder under the cursor, or else the pane's folder. The move uses the same rename, conflict dialog and open-edit check as dragging within a pane, and refreshes the panes that show either folder.

A cut moves only within one filesystem: the same server connection, in any pane or view that shows it, or this computer's local panes. Pasting on another server or across Local and Remote leaves the files untouched, keeps the cut and shows "Cut files can only be moved within the same server" (or "within this computer"); use Copy for those. Pasting into the folder the items already sit in clears the cut without moving anything, and pasting a folder into itself or one of its folders is refused with a notice, as a drag would be.

Cut puts the paths on the system clipboard as plain text only, so other apps never receive the files and cannot move or delete them. Whichever of Cut and Copy happened last wins: a later Copy in Vela (Ctrl/Cmd+C or F4) or any copy in another app clears the cut, and paste then behaves as before. Escape in a file list, disconnecting the server, or a refresh showing that the items are gone also clears it. Ctrl/Cmd+X in the path bar or a rename field still cuts text.

## Permissions

Right-click a selection in a remote pane and choose **Permissions…** to change its mode. Local panes do not offer it. The item is disabled when the selection holds only symbolic links. Chmod is plain SFTP, so every remote session supports it, including sessions opened over a caller-provided stream.

The dialog shows the item name, or "<n> items" for a multi-selection, and a grid of Read, Write and Execute for Owner, Group and Others. The octal field (`755`, or four digits such as `2775`) and the checkboxes follow each other; anything other than 3 or 4 digits from 0 to 7 shows an inline error and disables Apply. A symbolic preview such as `rwxr-xr-x` uses `s`/`S` for setuid and setgid and `t`/`T` for sticky, lowercase when the execute bit beneath is set. Owner and group are read-only, because changing ownership needs root: the name and id, such as "alejandro (1000)", when the listing named them, otherwise the numeric id. A selection with different owners or groups shows "Mixed".

In a multi-selection each bit is set, clear or mixed. A mixed checkbox shows a dash and the octal field stays empty with the placeholder "Mixed". Clicking a mixed bit sets it, again clears it, and a third click returns it to mixed. Apply changes only the bits the user changed: for each item, `new = (old & !changed) | (chosen & changed)`, so every untouched bit keeps that item's own value. A bit clicked back to its initial value counts as unchanged. Typing a valid octal value makes every bit explicit, including the special bits, which a 3-digit value clears. Apply stays disabled until something changes.

**Advanced** holds setuid, setgid and the sticky bit, each with a short explanation and a caution about setuid and setgid on programs. It opens by itself when a selected item already has a special bit.

When the selection contains a folder, **Apply to** chooses how far the change reaches:

- **Selected items only** (default).
- **Selected items and everything inside**.
- **Files inside only**: files inside the selected folders change; the selected folders and the folders inside keep their mode.
- **Folders inside only**: folders inside the selected folders change; the selected folders themselves and every file keep their mode.

Selected files always change. Recursion uses the same changed-bits rule, so clearing Others → Write recursively never removes Execute from folders. Folders change after their contents, so removing read or execute from folders does not stop the walk; a folder that cannot be listed is changed first when the change applies to it, then listed again.

Symbolic links are never changed or followed, since SFTP SETSTAT changes a link's target. Selected links and links found inside are skipped; the footer counts selected links, and a notice reports how many were skipped in total.

Apply runs on the session's worker. During a long run the button counts the items examined, and Cancel (or Esc) stops between items. Failures, such as "Operation not permitted" on items owned by someone else, do not stop the run; they appear afterwards in the banner below the panes with one `path · error` line per item (the first 20, then "…and N more"). A stopped run and skipped links are reported as a short notice. Affected listings refresh, so the Permissions column shows the new modes. Esc or a click on the backdrop closes the dialog without applying; Enter applies when Apply is available. The dialog has no keyboard shortcut.

## Activity

The strip at the bottom of a server's page, connected or not, shows what needs attention first: a transfer waiting for an answer, a failed one with its reason and **Retry**, a running one, then remote edits. It covers every server, so each entry names its route, such as `This computer → web-1`. **Activity** opens the whole list: transfers, remote edits and what the agents did. Its badge counts what needs you: transfers waiting or failed, edits in conflict or not uploaded, and pending agent approvals.

Transfers stay in Activity after their server disconnects, until **Clear** or until Vela quits. Past 50 that finished without errors, the oldest go; failed ones stay.

### Retry

A failed or canceled transfer can be retried with its original source and destination:

- Only what did not finish is sent again. If a single item of several failed, the others are left alone.
- Existing destinations are asked about again. An earlier "apply to all" answer is not reused.
- A file that the earlier attempt may have left half-written is asked about on its own and says so, even after applying Skip or Rename to all.
- Partial files of the earlier attempt are removed before the retry writes.
- It needs a live session with the same host, port and user. Without one the row says which server to connect, and offers no Retry. A copy between two servers needs both.

Moves inside a server or between local folders are not transfers, so they have no Retry.
