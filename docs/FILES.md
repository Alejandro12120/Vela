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
