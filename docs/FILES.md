# Files view layout and sorting

Drag the divider between file panes to resize them. Double-click it to restore an equal split. Each pane keeps at least 200 logical pixels when the window has room; smaller workspaces divide evenly. The saved ratio is retained when the window temporarily narrows.

Click Name, Size, Modified or Permissions to sort a pane. Clicking its active header reverses the order; the chevron shows the direction. Directories, including resolved directory symlinks, always precede files. Metadata ties use natural, case-insensitive names, then exact filesystem names. Missing metadata precedes known values in ascending order and follows them in descending order. Permissions compare permission/special bits, excluding the file-type bits.

Drag the left edge of a metadata header to resize its column: dragging left widens it, and dragging right narrows it. Double-click that handle to reset the column. Name fills the remaining space. Permissions, Modified and Size hide in that order as space runs out, preserving their saved widths. Name reserves 120 pixels of filename space plus its icon/indent area. Deeply nested names still truncate normally. During a column drag, visible columns stay fixed and growth stops when Name reaches its reserved space. A release without a width change does not save preferences.

`settings.toml` stores these preferences under `[files]` (`split_ratio`, default `0.5`), `[files.left]` and `[files.right]`. Each pane has a `sort` table (`column`, default `"name"`; `descending`, default `false`) and a `widths` table (`size = 65`, `modified = 122`, `permissions = 79`). Widths use logical pixels. Allowed ranges are 48–240, 80–300 and 72–240 respectively; the saved split ratio is limited to 0.15–0.85. Non-finite values fall back to defaults. Existing settings without these tables retain defaults.

Preferences belong to the left/right positions across server views. Changes save after a header click, handle double-click or pointer release. Sorting cached roots and subdirectories does not contact the server. Incoming listings use the current sort, including when a request completes after a header click. Sort comparisons use raw metadata and prepared name keys, with in-place unstable sorting and deterministic name ties.

## Selection

Click a row to select it. Shift+click selects a range; Ctrl+click (Cmd+click on macOS) toggles an item. Shift+Up/Down extends the range and Ctrl/Cmd+A selects all entries.

Drag in blank list space, including metadata and the space beside a name on unselected rows, to draw a selection box. Movement under 4 pixels remains a click. A click below the rows clears selection. The box selects intersecting rows, including rows reached by scrolling. Hold Shift to add to the selection at mouse-down, or Ctrl/Cmd to toggle against it. The list scrolls while the pointer stays near its top or bottom edge. Escape cancels the box and restores the original selection. Disclosure-arrow clicks only expand or collapse folders and never start a selection box. If the list misses a mouse release, the next pointer movement without the left button held ends the box.

Drag the icon or name to move selected files into a folder in the same pane, or copy them to the opposite pane through the transfer queue. On a selected row, the whole row drags the selection, including the gap after the name and the metadata columns; start a selection box from an unselected row or the space below the rows. Short names have a minimum 64 pixel drag area. Remote selections retain the usual external drag staging behavior.

### Dropping files from other apps

Drag files or folders from Finder, Dolphin or another file manager onto a remote pane to upload them. Dropping on a folder row (which highlights) uploads into that folder; dropping anywhere else in the pane uploads into the pane's current folder. Uploads go through the normal transfer queue, with the usual conflict dialog. On Linux (Wayland) and macOS this copies: the originals stay where they are, because Vela accepts only the Copy action there. Local panes do not accept drops from other apps. Windows does not accept them yet, and X11 sessions are untested.

Vela refuses a drop that includes any file inside its own drag staging folder (`$XDG_CACHE_HOME/vela/staging`, `~/Library/Caches/Vela/staging`), where the temporary copies of remote files prepared for a drag out live. The pane shows no highlight and nothing is uploaded, so dragging a staged copy back in cannot send it to the server. The check covers every dropped item, so a selection that mixes staged copies with other files is refused whole. The check compares real paths, so symlinks and `..` do not get around it.

## Cut and paste

Ctrl+X (Cmd+X on macOS) in a file list marks the selected items as cut. Their icons fade and their names turn secondary wherever they are visible, including other panes and views of the same server. Paste (Ctrl/Cmd+V) then moves them into the folder a regular paste would use: the selected folder under the cursor, or else the pane's folder. The move uses the same rename, conflict dialog and open-edit check as dragging within a pane, and refreshes the panes that show either folder.

A cut moves only within one filesystem: the same server connection, in any pane or view that shows it, or this computer's local panes. Pasting on another server or across Local and Remote leaves the files untouched, keeps the cut and shows "Cut files can only be moved within the same server" (or "within this computer"); use Copy for those. Pasting into the folder the items already sit in clears the cut without moving anything, and pasting a folder into itself or one of its folders is refused with a notice, as a drag would be.

Cut puts the paths on the system clipboard as plain text only, so other apps never receive the files and cannot move or delete them. Whichever of Cut and Copy happened last wins: a later Copy in Vela (Ctrl/Cmd+C or F4) or any copy in another app clears the cut, and paste then behaves as before. Escape in a file list, disconnecting the server, or a refresh showing that the items are gone also clears it. Ctrl/Cmd+X in the path bar or a rename field still cuts text.
